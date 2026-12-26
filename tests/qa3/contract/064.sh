#!/usr/bin/env bash
# try: one sidecar per engine, the browser's main process is killed while idle, in a self-test, in a state export and while a second open arrives
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"

# No Kage and no world: the sidecar as compose sets it up, on a network with no
# way out, and a client inside its container that is also the persona's proxy
# and the site. It finds the browser's main process by its profile in /proc,
# kills it, and counts what is left. The cap is one context, so that a place
# that a dead browser keeps is seen at once.
cat > "${OUT}/client.mjs" << 'JS'
import http from 'node:http';
import fs from 'node:fs';
import { randomBytes, randomUUID } from 'node:crypto';

const ENGINE = process.env.ENGINE;
const TOKEN = process.env.SIDECAR_TOKEN;
const PORT = Number(process.env.SIDECAR_PORT || 8090);
const HOST = 'site.test:8080';
const SITE = `http://${HOST}`;
const GO = '/tmp/qa3-go';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const say = (line) => process.stdout.write(`${line}\n`);
const note = (text) => say(`     ${ENGINE}: ${text}`);
const detail = (text) => say(String(text).slice(0, 1800).replace(/^/gm, '     | '));
function check(what, ok, expected, came, more) {
  say(`${ok ? 'PASS' : 'FAIL'} ${ENGINE}: ${what}: expected ${expected}, came ${came}`);
  if (!ok && more !== undefined) detail(more);
  return ok;
}
const notMet = (what) => say(`NOTMET ${ENGINE}: ${what}`);
const brief = (answer) =>
  answer === null || answer === undefined
    ? 'no answer'
    : JSON.stringify({ status: answer.status, error: answer.error, body: answer.body }, (key, value) =>
        typeof value === 'string' && value.length > 160 ? `${value.slice(0, 160)}...` : value,
      );
const short = (answer) =>
  answer === null || answer === undefined
    ? 'no answer'
    : `${answer.status}${answer.body?.code ? ` ${answer.body.code}` : ''}${answer.body?.reused !== undefined ? ` reused ${answer.body.reused}` : ''}${answer.error ? ` (${answer.error})` : ''}`;

/** Asks every `step` ms until true, `ms` at most. */
async function until(test, ms, step = 50) {
  const end = Date.now() + ms;
  for (;;) {
    if (await test()) return true;
    if (Date.now() > end) return false;
    await sleep(step);
  }
}

// ---- the site, which is the persona's proxy too --------------------------
const asked = [];
const askedFor = (p) => asked.filter((x) => x === p).length;
const site = http.createServer((req, res) => {
  let url;
  try {
    url = new URL(req.url);
  } catch {
    res.writeHead(400).end();
    return;
  }
  if (url.host !== HOST) {
    res.writeHead(502, { connection: 'close' }).end();
    return;
  }
  req.resume();
  if (url.pathname === '/favicon.ico') {
    res.writeHead(404).end();
    return;
  }
  asked.push(url.pathname + url.search);
  if (url.pathname === '/held') return; // never answered
  const title = url.pathname === '/plain' ? `plain ${url.searchParams.get('p')}` : 'words';
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end(`<!doctype html><html><head><meta charset="utf-8"><title>${title}</title></head><body><h1>${title}</h1><p>Some quiet words to read.</p></body></html>`);
});
site.on('connect', (_req, socket) => {
  socket.on('error', () => {});
  socket.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
});
site.on('clientError', (_error, socket) => socket.destroy());

// ---- the sidecar's API ----------------------------------------------------
/** A call on a connection of its own. `answer` is set once it came. */
function send(method, route, body, ms = 100_000) {
  const sent = { answer: null, done: false, at: Date.now(), took: null, drop: () => {}, promise: null };
  sent.promise = new Promise((resolve) => {
    const end = (answer) => {
      if (sent.done) return;
      clearTimeout(timer);
      sent.done = true;
      sent.answer = answer;
      sent.took = Date.now() - sent.at;
      resolve(answer);
    };
    const data = body === undefined ? undefined : JSON.stringify(body);
    const headers = { 'x-kage-sidecar-token': TOKEN };
    if (data !== undefined) {
      headers['content-type'] = 'application/json';
      headers['content-length'] = Buffer.byteLength(data);
    }
    const request = http.request({ host: '127.0.0.1', port: PORT, method, path: route, headers, agent: false }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let parsed = text;
        try {
          parsed = JSON.parse(text);
        } catch {}
        end({ status: res.statusCode, body: parsed });
      });
      res.on('error', (error) => end({ status: 0, error: error.message }));
    });
    request.on('error', (error) => end({ status: 0, error: error.message }));
    const timer = setTimeout(() => {
      end({ status: 0, error: `no answer within ${ms / 1000} s` });
      request.destroy();
    }, ms);
    sent.drop = () => {
      end({ status: 0, error: 'dropped by the client' });
      request.destroy();
    };
    request.end(data);
  });
  return sent;
}
const call = (method, route, body, ms) => send(method, route, body, ms).promise;

// What the contract lists for each route (sidecar openapi.json).
const COMMON = { 400: ['invalid_request'], 401: ['unauthorized'], 500: ['internal'] };
const ROUTES = {
  open: { ...COMMON, 201: null, 409: ['context_limit', 'context_conflict', 'context_busy'], 501: ['not_implemented'], 502: ['browser_launch_failed'] },
  op: { ...COMMON, 200: null, 404: ['context_not_found'], 409: ['context_busy'], 501: ['not_implemented'] },
  del: { ...COMMON, 204: null, 404: ['context_not_found'] },
};
function documented(what, route, answer) {
  const codes = ROUTES[route][answer?.status];
  const ok = codes === null || (Array.isArray(codes) && codes.includes(answer.body?.code) && typeof answer.body?.message === 'string');
  return check(`${what}: the answer is one the contract lists`, ok, `a status of the route with its {code, message}`, short(answer), brief(answer));
}

// ---- the processes of the container ---------------------------------------
function processes() {
  const found = [];
  for (const name of fs.readdirSync('/proc')) {
    if (!/^\d+$/.test(name)) continue;
    try {
      const stat = fs.readFileSync(`/proc/${name}/stat`, 'utf8');
      const rest = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
      found.push({
        pid: Number(name),
        comm: stat.slice(stat.indexOf('(') + 1, stat.lastIndexOf(')')),
        state: rest[0],
        ppid: Number(rest[1]),
        start: rest[19],
        args: fs.readFileSync(`/proc/${name}/cmdline`, 'utf8').split('\0').join(' '),
      });
    } catch {}
  }
  return found;
}
/** The main processes of the browsers of a persona (of any, with no id). */
function browsers(id) {
  const matches = processes().filter(
    (p) =>
      p.state !== 'Z' &&
      p.args.includes(id === undefined ? '/personas/' : `/personas/${id}/`) &&
      (ENGINE === 'chromium'
        ? p.args.includes('--user-data-dir=') && !p.args.includes('--type=')
        : p.args.includes('-juggler-pipe') && !p.args.includes('-contentproc')),
  );
  const pids = new Set(matches.map((p) => p.pid));
  return matches.filter((p) => !pids.has(p.ppid));
}
function under(pid, all = processes()) {
  return all.filter((p) => p.ppid === pid).flatMap((p) => [p, ...under(p.pid, all)]);
}
const alive = (list) => {
  const now = processes();
  return list.filter((was) => now.some((p) => p.pid === was.pid && p.start === was.start && p.state !== 'Z'));
};
const xvfbs = () => processes().filter((p) => p.comm === 'Xvfb' && p.state !== 'Z').length;
const xlocks = () => fs.readdirSync('/tmp').filter((n) => /^\.X\d+-lock$/.test(n)).length;
const downloadDirs = () => fs.readdirSync('/tmp').filter((n) => n.startsWith('kage-downloads-')).length;
const zombies = () => processes().filter((p) => p.state === 'Z').length;
let base = { xvfb: 0, locks: 0, dirs: 0 };

/** Ends the browser of a persona at once; `null` (and NOT MET) where it is not one process. */
function kill(who, what) {
  const roots = browsers(who.id);
  if (roots.length !== 1) {
    notMet(`${what}: ${roots.length} browser main processes of the persona were found, one was wanted`);
    return null;
  }
  const tree = [roots[0], ...under(roots[0].pid)];
  process.kill(roots[0].pid, 'SIGKILL');
  return { pid: roots[0].pid, main: roots[0], tree };
}
async function gone(what, killed) {
  await until(() => alive(killed.tree).length === 0, 15_000);
  const left = alive(killed.tree);
  check(`${what}: no process of the dead browser is left`, left.length === 0, 'none within 15 s',
    left.length === 0 ? 'none' : left.map((p) => `${p.comm} ${p.state}`).join(', '));
}

/** With `n` contexts open: n browsers, n displays, n locks, n download folders. */
async function leftovers(what, n) {
  const now = () => ({ browsers: browsers().length, xvfb: xvfbs() - base.xvfb, locks: xlocks() - base.locks, dirs: downloadDirs() - base.dirs });
  const right = (s) => s.browsers === n && s.xvfb === n && s.locks === n && s.dirs === n;
  await until(() => right(now()), 20_000, 200);
  const state = now();
  check(`${what}: nothing old is left (browsers, Xvfb, X locks, download folders)`, right(state),
    `${n} of each`, `${state.browsers}, ${state.xvfb}, ${state.locks}, ${state.dirs}`);
}

// ---- personas and contexts ------------------------------------------------
const known = new Set();
async function persona() {
  const generated = await call('POST', '/v1/personas/generate', {
    seed: randomBytes(32).toString('hex'),
    claimed_os: ENGINE === 'chromium' ? 'linux' : 'windows',
    languages: ['en-GB', 'en'],
    generator: ENGINE === 'chromium' ? null : 'camoufox-js',
  });
  if (generated.status !== 200) throw new Error(`no persona: ${brief(generated)}`);
  const id = randomUUID();
  return {
    id,
    context: null,
    claimed_os: generated.body.summary.claimed_os,
    major: generated.body.summary.browser_major,
    request: {
      persona_id: id,
      fingerprint: generated.body.fingerprint,
      proxy: { server: 'http://127.0.0.1:3128', username: 'try', password: randomUUID() },
      locale: 'en-GB',
      languages: ['en-GB', 'en'],
      timezone: 'Europe/London',
      geolocation: null,
      screen: generated.body.summary.screen,
      profile_dir: `personas/${id}`,
    },
  };
}
function sendOpen(who, ms) {
  const sent = send('POST', '/v1/contexts', who.request, ms);
  sent.promise.then((answer) => {
    if (answer.status === 201) {
      who.context = answer.body.context_id;
      known.add(answer.body.context_id);
    }
  });
  return sent;
}
const open = (who) => sendOpen(who).promise;
/** Again for as long as it is refused context_busy, 60 s at most. */
async function notBusy(ask) {
  const end = Date.now() + 60_000;
  let refusals = 0;
  for (;;) {
    const answer = await ask();
    if (!(answer.status === 409 && answer.body?.code === 'context_busy') || Date.now() > end) return { answer, refusals };
    refusals += 1;
    await sleep(250);
  }
}
const remove = (id) => call('DELETE', `/v1/contexts/${id}`);
const inUse = async () => (await call('GET', '/v1/health', undefined, 10_000)).body?.contexts_in_use;

const navigate = (context, tag, ms) =>
  call('POST', `/v1/contexts/${context}/navigate`, {
    url: `${SITE}/plain?p=${tag}`,
    wait: { until: 'load' },
    capture: { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
    timeout_ms: 30_000,
  }, ms);
const rightPage = (tag, answer) => {
  const body = answer.body ?? {};
  return answer.status === 200 && body.error === null && body.status === 200 && body.title === `plain ${tag}` &&
    String(body.dom_html).includes(`<h1>plain ${tag}</h1>`);
};
/** A page that works, on the context the persona has now. */
async function works(what, who, tag) {
  const { answer, refusals } = await notBusy(() => navigate(who.context, tag));
  if (refusals > 0) note(`${what}: ${refusals} refusals context_busy before the page`);
  const ok = check(`${what}: a page works`, rightPage(tag, answer), `200, error null, "plain ${tag}"`,
    `${short(answer)}, error ${JSON.stringify(answer.body?.error ?? null)}, title ${JSON.stringify(answer.body?.title ?? null)}`, brief(answer));
  check(`${what}: the site was asked for that page`, askedFor(`/plain?p=${tag}`) === 1, 'once', `${askedFor(`/plain?p=${tag}`)} times`);
  return ok;
}

/** No context and no browser, whatever the part before left. */
async function clean() {
  for (const id of known) await notBusy(() => remove(id));
  known.clear();
  if (!(await until(() => browsers().length === 0, 15_000, 200))) {
    note(`browsers were left with every context deleted: ${browsers().length}; they are ended`);
    for (const p of browsers()) {
      try {
        process.kill(p.pid, 'SIGKILL');
      } catch {}
    }
  }
}
/** An open context with a page behind it: what each part starts from. */
async function fresh(what, who, tag) {
  await clean();
  const answer = await open(who);
  if (answer.status !== 201) {
    notMet(`${what}: no context to begin with: ${brief(answer)}`);
    return false;
  }
  const page = await navigate(who.context, tag);
  if (!rightPage(tag, page)) {
    notMet(`${what}: no page to begin with: ${brief(page)}`);
    return false;
  }
  return true;
}
/** The next open of a persona whose browser died: a new browser, and it works. */
async function reopens(what, who, tag) {
  const { answer, refusals } = await notBusy(() => open(who));
  if (refusals > 0) note(`${what}: the open was refused context_busy ${refusals} times first`);
  documented(`${what}, the next open`, 'open', answer);
  if (!check(`${what}: the next open has a new browser`, answer.status === 201 && answer.body.reused === false, '201, reused false', short(answer), brief(answer)))
    if (answer.status !== 201) return false;
  return works(`${what}, after it`, who, tag);
}

const cookie = () => ({
  domain: 'site.test', host_only: true, path: '/', name: 'kept', value: 'v1', secure: false, http_only: false,
  same_site: null, expires_at: new Date(Date.now() + 30 * 86_400_000).toISOString(),
});
const exportRoute = (context) => [`POST`, `/v1/contexts/${context}/state/export`, { origin: SITE }];
const hasCookie = (answer) => (answer.body?.cookies ?? []).some((c) => c.name === 'kept' && c.value === 'v1');
async function withCookie(what, who) {
  const imported = await call('POST', `/v1/contexts/${who.context}/state/import`, { origin: SITE, cookies: [cookie()] });
  const exported = await call(...exportRoute(who.context));
  return check(`${what}: before the death the export has the cookie`, imported.status === 200 && exported.status === 200 && hasCookie(exported),
    '200 and the cookie', `${short(imported)}, ${short(exported)}`, brief(exported));
}

const selftest = (who, id, url) =>
  send('POST', `/v1/contexts/${who.context}/selftest`, {
    expected: { claimed_os: who.claimed_os, browser_major: who.major, timezone: 'Europe/London', languages: ['en-GB', 'en'] },
    pages: [{ id, url, kind: 'generic', settle_ms: 0, rules: [{ check: 'words', pattern: 'quiet words', expect: 'match', hard: true }] }],
    timeout_ms: 25_000,
  }, 90_000);
async function ordinarySelftest(what, who, tag) {
  const answer = await selftest(who, 'words', `${SITE}/words?p=${tag}`).promise;
  return check(`${what}: a self-test of a page that answers`, answer.status === 200 && answer.body.passed === true && answer.body.complete === true,
    '200, passed true, complete true', `${short(answer)}, passed ${answer.body?.passed}, complete ${answer.body?.complete}`, brief(answer));
}

// ---- the parts ------------------------------------------------------------
async function ordinary(a, b) {
  const opened = await open(a);
  if (!check('ordinary: a context opens', opened.status === 201 && opened.body.reused === false, '201, reused false', short(opened), brief(opened))) return false;
  if (!(await works('ordinary', a, 'base'))) return false;
  if (!(await ordinarySelftest('ordinary', a, 'base'))) return false;
  if (!(await withCookie('ordinary', a))) return false;
  const again = await open(a);
  check('ordinary: a second open of a live persona', again.status === 201 && again.body.reused === true && again.body.context_id === opened.body.context_id,
    '201, reused true, the same id', short(again), brief(again));
  const other = await open(b);
  check('ordinary: a second persona at a cap of one', other.status === 409 && other.body.code === 'context_limit', '409 context_limit', short(other), brief(other));
  await leftovers('ordinary', 1);
  const found = browsers(a.id).length;
  if (found !== 1) notMet(`ordinary: the browser's main process cannot be told apart (${found} found); no kill would mean anything`);
  return found === 1;
}

async function idleAndAnother(a, b) {
  const what = 'idle, then another persona';
  if (!(await fresh(what, a, 'idle1'))) return;
  const old = a.context;
  const killed = kill(a, what);
  if (killed === null) return;
  await gone(what, killed);
  say('LOOK');
  await until(() => fs.existsSync(GO), 30_000, 100);
  const freed = await until(async () => (await inUse()) === 0, 20_000, 500);
  check(`${what}: a context whose browser died is not left in the table (spec 10.6)`, freed, 'contexts_in_use 0 within 20 s', `${await inUse()}`);
  note(`${what}: before anyone asks: ${xvfbs() - base.xvfb} Xvfb of its own still runs, ${downloadDirs() - base.dirs} download folders`);
  let other = await open(b);
  documented(`${what}, the other persona`, 'open', other);
  if (!check(`${what}: the dead browser's place under the cap is free`, other.status === 201, '201', short(other), brief(other))) {
    const deleted = await remove(old);
    documented(`${what}, delete of the dead context`, 'del', deleted);
    check(`${what}: the dead context can be deleted`, deleted.status === 204, '204', short(deleted), brief(deleted));
    other = await open(b);
    check(`${what}: then the other persona opens`, other.status === 201, '201', short(other), brief(other));
  }
  if (other.status !== 201) return;
  await works(`${what}, the other persona`, b, 'other1');
  await leftovers(what, 1);
}

async function idleAndSame(a) {
  const what = 'idle, then the same persona';
  if (!(await fresh(what, a, 'idle2'))) return;
  await withCookie(what, a);
  const old = a.context;
  const killed = kill(a, what);
  if (killed === null) return;
  await gone(what, killed);
  await sleep(1000);
  if (!(await reopens(what, a, 'same1'))) return;
  note(`${what}: the context id is ${a.context === old ? 'the same' : 'a new one'}`);
  const exported = await call(...exportRoute(a.context));
  note(`${what}: the cookie set just before the kill is ${hasCookie(exported) ? 'still there' : 'gone'} (${short(exported)})`);
  const count = await inUse();
  check(`${what}: one place under the cap is taken`, count === 1, '1', `${count}`);
  await leftovers(what, 1);
}

async function idleAndNavigate(a) {
  const what = 'idle, then a navigate without an open';
  if (!(await fresh(what, a, 'idle3'))) return;
  const old = a.context;
  const killed = kill(a, what);
  if (killed === null) return;
  await gone(what, killed);
  await sleep(1000);
  const first = await navigate(old, 'noopen');
  documented(what, 'op', first);
  const busy = first.status === 409 && first.body?.code === 'context_busy';
  const unknown = first.status === 404 && first.body?.code === 'context_not_found';
  check(`${what}: refused while the browser is replaced, or as a context that is gone`, busy || unknown,
    '409 context_busy or 404 context_not_found', `${short(first)}, error ${JSON.stringify(first.body?.error ?? null)}`, brief(first));
  if (busy) await works(`${what}, the same id`, a, 'noopen');
  else await reopens(what, a, 'noopen2');
  await leftovers(what, 1);
}

async function duringSelftest(a) {
  const what = 'in a self-test';
  if (!(await fresh(what, a, 'st0'))) return;
  const running = selftest(a, 'held', `${SITE}/held?p=st`);
  await until(() => askedFor('/held?p=st') >= 1 || running.done, 30_000, 20);
  if (running.done || askedFor('/held?p=st') < 1) {
    notMet(`${what}: ${running.done ? 'it had answered' : 'the site was not asked for its page in 30 s'}: ${brief(running.answer)}`);
    running.drop();
    return;
  }
  const killed = kill(a, what);
  if (killed === null) {
    running.drop();
    return;
  }
  const at = Date.now();
  await until(() => running.done, 30_000);
  const answer = running.answer;
  check(`${what}: it answers once its browser is dead`, running.done && answer.status !== 0, 'an answer within 30 s',
    running.done ? `${short(answer)} after ${Date.now() - at} ms` : 'none');
  if (!running.done) running.drop();
  else {
    documented(what, 'op', answer);
    if (answer.status === 200)
      check(`${what}: the report of a dead browser did not pass and is not complete`, answer.body.passed === false && answer.body.complete === false,
        'passed false, complete false', `passed ${answer.body.passed}, complete ${answer.body.complete}`, brief(answer));
    else note(`${what}: ${brief(answer)}`);
  }
  await gone(what, killed);
  await reopens(what, a, 'st1');
  check(`${what}: the site was asked for the self-test page`, askedFor('/held?p=st') === 1, 'once', `${askedFor('/held?p=st')} times`);
  await ordinarySelftest(`${what}, after it`, a, 'st2');
  await leftovers(what, 1);
}

async function duringExport(a) {
  const what = 'in a state export';
  if (!(await fresh(what, a, 'ex0'))) return;
  if (!(await withCookie(what, a))) return;
  const roots = browsers(a.id);
  if (roots.length !== 1) {
    notMet(`${what}: ${roots.length} browser main processes`);
    return;
  }
  // Stopped, the browser cannot answer: the export is under way until it dies.
  process.kill(roots[0].pid, 'SIGSTOP');
  const running = send(...exportRoute(a.context), 90_000);
  const probe = await call(...exportRoute(a.context), 5_000);
  const met = !running.done && probe.status === 409 && probe.body?.code === 'context_busy';
  if (!met) notMet(`${what}: the export was not seen under way: it ${running.done ? `answered ${short(running.answer)}` : 'ran'}, a second one got ${short(probe)}`);
  const killed = kill(a, what);
  if (killed === null) {
    process.kill(roots[0].pid, 'SIGCONT');
    running.drop();
    return;
  }
  const at = Date.now();
  await until(() => running.done, 30_000);
  const answer = running.answer;
  if (met) {
    check(`${what}: it answers once its browser is dead`, running.done && answer.status !== 0, 'an answer within 30 s',
      running.done ? `${short(answer)} after ${Date.now() - at} ms` : 'none');
    if (running.done) {
      documented(what, 'op', answer);
      check(`${what}: no success without the cookie`, answer.status !== 200 || hasCookie(answer), 'an error, or the cookie', `${short(answer)}`, brief(answer));
      note(`${what}: ${brief(answer)}`);
    }
  }
  if (!running.done) running.drop();
  await gone(what, killed);
  await reopens(what, a, 'ex1');
  await leftovers(what, 1);
}

async function exportOfDead(a) {
  const what = 'an export of a browser that already died';
  if (!(await fresh(what, a, 'dead0'))) return;
  if (!(await withCookie(what, a))) return;
  const old = a.context;
  const killed = kill(a, what);
  if (killed === null) return;
  await gone(what, killed);
  await sleep(1000);
  const answer = await call(...exportRoute(old), 30_000);
  documented(what, 'op', answer);
  check(`${what}: no success without the cookie`, answer.status !== 200 || hasCookie(answer), 'an error, or the cookie', short(answer), brief(answer));
  note(`${what}: ${brief(answer)}`);
  await reopens(what, a, 'dead1');
  await leftovers(what, 1);
}

async function opensWithTheDeath(a) {
  const what = 'three opens in the instant of the death';
  if (!(await fresh(what, a, 'race0'))) return;
  const killed = kill(a, what);
  if (killed === null) return;
  const sent = [sendOpen(a), sendOpen(a), sendOpen(a)];
  const early = sent.map((s) => s.promise.then(() => alive([killed.main]).length > 0));
  const answers = await Promise.all(sent.map((s) => s.promise));
  const lived = await Promise.all(early);
  note(`${what}: ${answers.map((x, i) => `${short(x)}${lived[i] ? ' (old process still there)' : ''}`).join('; ')}`);
  for (const answer of answers) {
    check(`${what}: each is opened or busy`, answer.status === 201 || (answer.status === 409 && answer.body?.code === 'context_busy'),
      '201 or 409 context_busy', short(answer), brief(answer));
  }
  await gone(what, killed);
  await sleep(1000);
  const last = await notBusy(() => open(a));
  const opened = [...answers, last.answer].filter((x) => x.status === 201);
  check(`${what}: the persona opens after them`, last.answer.status === 201, '201', short(last.answer), brief(last.answer));
  check(`${what}: one of the answers says that the browser is new`, opened.some((x) => x.body.reused === false),
    'reused false in one of them', opened.map((x) => `reused ${x.body.reused}`).join(', '));
  await works(what, a, 'race1');
  await leftovers(what, 1);
}

async function openWhileReplacing(a) {
  const what = 'a second open while the first starts the new browser';
  if (!(await fresh(what, a, 'two0'))) return;
  const killed = kill(a, what);
  if (killed === null) return;
  await gone(what, killed);
  await sleep(1000);
  const first = sendOpen(a);
  const started = () => browsers(a.id).some((p) => p.pid !== killed.pid);
  await until(() => first.done || started(), 30_000, 5);
  const met = !first.done && started();
  const second = sendOpen(a);
  const [one, two] = [await first.promise, await second.promise];
  if (!met) notMet(`${what}: the first open was not seen starting a browser (first ${short(one)})`);
  else {
    documented(`${what}, first`, 'open', one);
    documented(`${what}, second`, 'open', two);
    check(`${what}: the first opens a new browser`, one.status === 201 && one.body.reused === false, '201, reused false', short(one), brief(one));
    const same = two.status === 201 && two.body.reused === true && two.body.context_id === one.body?.context_id;
    check(`${what}: the second gets that one, or is busy`, same || (two.status === 409 && two.body?.code === 'context_busy'),
      '201 reused true with the same id, or 409 context_busy', short(two), brief(two));
  }
  await works(what, a, 'two1');
  const count = browsers(a.id).length;
  check(`${what}: one browser on the profile`, count === 1, '1', `${count}`);
  await leftovers(what, 1);
}

/** The new browser dies as it starts, and a second open waits for it. */
async function dyingStart(a, when) {
  const what = `the starting browser dies (${when}) while a second open waits`;
  const tag = when === 'at once' ? 'early' : 'late';
  if (!(await fresh(what, a, `${tag}0`))) return;
  const killed = kill(a, what);
  if (killed === null) return;
  await gone(what, killed);
  await sleep(1000);
  const first = sendOpen(a, 90_000);
  const child = ENGINE === 'chromium' ? '--type=renderer' : '-contentproc';
  const newer = () => browsers(a.id).find((p) => p.pid !== killed.pid);
  const there = () => {
    const found = newer();
    return found !== undefined && (when === 'at once' || under(found.pid).some((p) => p.args.includes(child)));
  };
  await until(() => first.done || there(), 30_000, 5);
  const second = sendOpen(a, 90_000);
  await inUse();
  const found = newer();
  if (first.done || found === undefined) {
    notMet(`${what}: the first open ${first.done ? `had answered ${short(first.answer)}` : 'started no browser that was seen'}`);
    await second.promise;
    await first.promise;
    return;
  }
  const tree = [found, ...under(found.pid)];
  process.kill(found.pid, 'SIGKILL');
  const at = Date.now();
  await until(() => first.done, 45_000);
  check(`${what}: the first open answers soon`, first.done && first.answer.status !== 0, 'an answer within 45 s',
    first.done ? `${short(first.answer)} after ${Date.now() - at} ms` : 'none');
  const one = await first.promise;
  const two = await second.promise;
  note(`${what}: first ${short(one)}, second ${short(two)}`);
  documented(`${what}, first`, 'open', one);
  documented(`${what}, second`, 'open', two);
  await gone(what, { tree });
  const last = await notBusy(() => open(a));
  documented(`${what}, the open after`, 'open', last.answer);
  if (check(`${what}: the persona opens after it`, last.answer.status === 201, '201', short(last.answer), brief(last.answer))) {
    await works(what, a, `${tag}1`);
    await leftovers(what, 1);
  }
}

async function atTheEnd(a, b) {
  const what = 'at the end';
  await clean();
  const one = await open(a);
  const two = await open(b);
  check(`${what}: the cap still counts to one`, one.status === 201 && two.status === 409 && two.body?.code === 'context_limit',
    '201, then 409 context_limit', `${short(one)}, then ${short(two)}`, brief(two));
  if (one.status === 201) {
    const deleted = await remove(one.body.context_id);
    check(`${what}: it closes`, deleted.status === 204, '204', short(deleted), brief(deleted));
  }
  const three = await open(b);
  check(`${what}: the freed place is taken by another`, three.status === 201, '201', short(three), brief(three));
  await works(what, b, 'last');
  if (three.status === 201) await remove(three.body.context_id);
  const count = await inUse();
  check(`${what}: no context is counted`, count === 0, '0', `${count}`);
  await leftovers(what, 0);
  if (ENGINE === 'chromium') {
    const locked = [a, b].filter((who) => {
      try {
        fs.readlinkSync(`/var/lib/kage/personas/personas/${who.id}/user-data/SingletonLock`);
        return true;
      } catch {
        return false;
      }
    }).length;
    check(`${what}: no profile is left locked after a close`, locked === 0, '0 SingletonLock', `${locked}`);
  }
  note(`${what}: ${zombies()} zombie processes`);
}

async function main() {
  await new Promise((resolve) => site.listen(3128, '127.0.0.1', resolve));
  base = { xvfb: xvfbs(), locks: xlocks(), dirs: downloadDirs() };
  note(`before any context: ${base.xvfb} Xvfb, ${base.locks} X locks, ${base.dirs} download folders`);
  const a = await persona();
  const b = await persona();
  if (!(await ordinary(a, b))) return;
  const parts = [
    ['idle and another', () => idleAndAnother(a, b)],
    ['idle and the same', () => idleAndSame(a)],
    ['idle and navigate', () => idleAndNavigate(a)],
    ['self-test', () => duringSelftest(a)],
    ['export under way', () => duringExport(a)],
    ['export of a dead one', () => exportOfDead(a)],
    ['opens with the death', () => opensWithTheDeath(a)],
    ['open while replacing', () => openWhileReplacing(a)],
    ['dies at once as it starts', () => dyingStart(a, 'at once')],
    ['dies late as it starts', () => dyingStart(a, 'with a renderer')],
    ['the end', () => atTheEnd(a, b)],
  ];
  for (const [name, part] of parts) {
    say(`     ${ENGINE}: == ${name}`);
    try {
      await part();
    } catch (error) {
      say(`FAIL ${ENGINE}: ${name}: the part itself failed`);
      detail(error?.stack ?? error);
    }
  }
}

try {
  await main();
  say('END');
} catch (error) {
  say(`FAIL ${ENGINE}: the client itself failed`);
  detail(error?.stack ?? error);
}
process.exit(0);
JS
chmod a+r "${OUT}/client.mjs"

docker network create --internal qa3-064 > /dev/null || { _bench "no network"; exit 3; }
SIDECAR_TOKEN="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
export SIDECAR_TOKEN

sidecar_up() { docker exec "qa3-064-$1" node dist/healthcheck.js; }

for engine in chromium firefox; do
    echo "==> ${engine}"
    name="qa3-064-${engine}"
    own=(--pids-limit 1024)
    if [ "${engine}" = chromium ]; then own=(--pids-limit 4096 --security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json"); fi
    docker run --detach --label qa3 --name "${name}" --network qa3-064 \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true "${own[@]}" \
        --init --shm-size 1g --tmpfs /tmp --memory 4g --cpus 2 \
        --volume /var/lib/kage/personas --volume /var/lib/kage/artifacts/sidecar \
        --volume "$(realpath "${OUT}/client.mjs"):/try/client.mjs:ro" \
        --env SIDECAR_TOKEN --env SIDECAR_MAX_CONTEXTS=1 --env SIDECAR_CONTEXT_IDLE_MS=900000 --env SIDECAR_AUDIO=pulse \
        "kage-browser-${engine}:dev" > /dev/null || { _bench "the ${engine} sidecar did not start"; exit 3; }
    until_true 90 "the ${engine} sidecar answers its health check" sidecar_up "${engine}"
    if [ "${HELD}" != true ]; then
        docker logs --tail 40 "${name}" 2>&1
        docker rm --force --volumes "${name}" > /dev/null
        continue
    fi
    ended=0 failed_before="${_failed}" unmet_before="${_unmet}"
    while IFS= read -r line; do
        case "${line}" in
        "PASS "*) pass "${line#PASS }" ;;
        "FAIL "*) fail "${line#FAIL }" ;;
        "NOTMET "*) not_met "${line#NOTMET }" ;;
        LOOK)
            # The first death of this container, and nothing has asked for the persona since.
            sleep 3
            said="$(docker logs "${name}" 2>&1 | grep -iE 'browser (has )?(ended|died|crashed|closed|gone)|disconnected' | tail -n 3 | cut -c 1-400)"
            equal "${engine}: the death of an idle browser is reported in the log before anyone asks (spec 10.6)" "$([ -n "${said}" ] && echo yes || echo no)" yes
            if [ -n "${said}" ]; then echo "${said}"; fi
            docker exec "${name}" touch /tmp/qa3-go
            ;;
        END) ended=1 ;;
        *) echo "${line}" ;;
        esac
    done < <(timeout 900 docker exec "${name}" node /try/client.mjs 2>&1)
    equal "${engine}: the client ran to its end" "${ended}" 1
    equal "${engine}: the sidecar still runs" "$(docker inspect --format '{{.State.Running}}' "${name}")" true
    equal "${engine}: and was not started again" "$(docker inspect --format '{{.RestartCount}}' "${name}")" 0
    if [ "${_failed}" -gt "${failed_before}" ] || [ "${_unmet}" -gt "${unmet_before}" ]; then
        echo "     warnings and errors of the ${engine} sidecar, the last ones:"
        docker logs "${name}" 2>&1 | grep -E '"level":"(WARN|ERROR|FATAL)"' | tail -n 40 | cut -c 1-600
    fi
    # Its log is kept by the runner only while the container is there.
    docker logs "${name}" > "${OUT}/sidecar-${engine}.log" 2>&1
    docker rm --force --volumes "${name}" > /dev/null
done
finish
