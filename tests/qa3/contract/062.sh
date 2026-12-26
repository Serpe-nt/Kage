#!/usr/bin/env bash
# try: a sidecar of its own, each engine: DELETE of a context during a navigate, a flow, a self-test, an open and a replacement; an open during a close; the persona again
# limit: 45m
set -uo pipefail
source "${QA3}/lib.sh"

# The try speaks to a sidecar's own API from inside its container (client.mjs
# below), where it also sees the browser processes (/proc), the X displays
# (/tmp) and the profile's locks. The token is made here and goes by the
# environment only. Kage of the world is not used; its proxies and sites are.

up || exit 3

cat > "${OUT}/client.mjs" <<'JS'
import { randomBytes, randomUUID } from 'node:crypto';
import { lstatSync, readdirSync, readFileSync } from 'node:fs';

const mode = process.argv[2]; // main | worn
const engine = process.env.ENGINE;
const token = process.env.SIDECAR_TOKEN;
const BASE = 'http://127.0.0.1:8090';
const SITE = 'http://qa.kage.test:8091';
const WORDS = 'marker words 062';
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// --- what is said -----------------------------------------------------------
let failed = 0;
let unmet = 0;
class Stop extends Error {}
const show = (value) => (typeof value === 'string' ? value : JSON.stringify(value) ?? String(value));
function check(ok, what, expected, got) {
  console.log(`${ok ? 'PASS' : 'FAIL'} ${engine} ${mode}: ${what}`);
  if (!ok) {
    failed += 1;
    console.log(`     | expected: ${expected}`);
    console.log(`     | got: ${show(got).slice(0, 1500)}`);
  }
  return ok;
}
function must(ok, what, expected, got) {
  if (!check(ok, what, expected, got)) throw new Stop(what);
}
function notMet(what) {
  unmet += 1;
  console.log(`NOT MET ${engine} ${mode}: ${what}`);
}
const note = (text) => console.log(`     ${text}`);

// --- the sidecar ------------------------------------------------------------
async function api(method, path, body) {
  const headers = { 'x-kage-sidecar-token': token };
  if (body !== undefined) headers['content-type'] = 'application/json';
  try {
    const answer = await fetch(BASE + path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(150_000),
    });
    const text = await answer.text();
    let json = null;
    try {
      json = JSON.parse(text);
    } catch {
      /* NDJSON, or no body */
    }
    return { status: answer.status, text, json, code: json?.code ?? null };
  } catch (error) {
    return { status: 0, text: String(error), json: null, code: null };
  }
}
/** A call that is not waited for: `done` says whether it was answered. */
function start(method, path, body) {
  const handle = { done: false, answer: null };
  handle.promise = api(method, path, body).then((answer) => {
    handle.done = true;
    handle.answer = answer;
    return answer;
  });
  return handle;
}
const short = (a) => `HTTP ${a.status} ${a.text.slice(0, 700)}`;
const inUse = async () => (await api('GET', '/v1/health')).json?.contexts_in_use;
async function until(condition, seconds, every = 200) {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    if (await condition()) return true;
    if (Date.now() >= end) return false;
    await sleep(every);
  }
}

// --- the site ---------------------------------------------------------------
async function page(path, more = {}) {
  const route = {
    path,
    body: `<!doctype html><title>062</title><h1>A page</h1><p>${WORDS}. A person reads these words.</p>`,
    ...more,
  };
  const answer = await fetch(`${SITE}/__set`, { method: 'POST', body: JSON.stringify(route) });
  if ((await answer.text()) !== 'ok') throw new Stop(`the site refused ${path}`);
}
const seen = async (path) => (await (await fetch(`${SITE}/__log`)).json()).filter((r) => r.url === path);

// --- processes, displays, locks ---------------------------------------------
function processes() {
  const all = [];
  for (const name of readdirSync('/proc')) {
    if (!/^\d+$/.test(name) || Number(name) === process.pid) continue;
    try {
      const status = readFileSync(`/proc/${name}/status`, 'utf8');
      const field = (key) => new RegExp(`^${key}:\\s*(.*)$`, 'm').exec(status)?.[1] ?? '';
      all.push({
        pid: Number(name),
        ppid: Number(field('PPid')),
        name: field('Name') + (field('State').startsWith('Z') ? ' (zombie)' : ''),
        line: readFileSync(`/proc/${name}/cmdline`, 'utf8').split('\0').join(' '),
      });
    } catch {
      /* gone while it was read */
    }
  }
  return all;
}
/** The main processes of the persona's browsers: one for each browser. */
function mains() {
  const is = (p) =>
    engine === 'chromium'
      ? p.line.includes('--user-data-dir=') && p.line.includes('/t062') && !p.line.includes('--type=')
      : p.line.includes('-juggler-pipe') && !p.line.includes('-contentproc');
  const found = processes().filter(is);
  const pids = new Set(found.map((p) => p.pid));
  return found.filter((p) => !pids.has(p.ppid)).map((p) => p.pid);
}
function displays() {
  const found = [];
  for (const name of readdirSync('/tmp')) if (/^\.X\d+-lock$/.test(name)) found.push(name);
  try {
    for (const name of readdirSync('/tmp/.X11-unix')) found.push(`.X11-unix/${name}`);
  } catch {
    /* none was ever made */
  }
  return found.sort();
}
function locks(folder = '/var/lib/kage/personas', found = []) {
  let names = [];
  try {
    names = readdirSync(folder);
  } catch {
    return found;
  }
  for (const name of names) {
    const path = `${folder}/${name}`;
    try {
      // `lock` is Firefox's link; `.parentlock` stays by design, `LOCK` is a database's.
      if (['SingletonLock', 'SingletonSocket', 'SingletonCookie', 'lock'].includes(name)) found.push(path);
      else if (lstatSync(path).isDirectory()) locks(path, found);
    } catch {
      /* gone */
    }
  }
  return found;
}
function snapshot() {
  const names = {};
  for (const p of processes()) names[p.name] = (names[p.name] ?? 0) + 1;
  return { names, displays: displays(), locks: locks() };
}
let baseline = null;
function beyond() {
  const now = snapshot();
  const more = [];
  for (const [name, count] of Object.entries(now.names)) {
    if (count > (baseline.names[name] ?? 0)) more.push(`${count - (baseline.names[name] ?? 0)} more process '${name}'`);
  }
  for (const d of now.displays) if (!baseline.displays.includes(d)) more.push(`display file ${d}`);
  for (const l of now.locks) if (!baseline.locks.includes(l)) more.push(`lock ${l}`);
  return more;
}
/** No context, and nothing of a browser beyond what one ordinary visit left. */
async function asBefore(what) {
  let more = [];
  await until(async () => (more = beyond()).length === 0, 30, 500);
  check(
    more.length === 0 && (await inUse()) === 0,
    `${what}: within 30 s no context, and processes, displays and locks as after the first visit`,
    'nothing beyond the baseline, contexts_in_use 0',
    { more, contexts_in_use: await inUse() },
  );
}

// --- the persona and its context --------------------------------------------
let request = null;
let lastId = null;
let health = null;
const languages = ['en-US', 'en'];
async function persona() {
  const answer = await api('POST', '/v1/personas/generate', {
    // Fixed, so that a run can be made again (as tests/qa3/bench/004.test.ts).
    seed: 'ab'.repeat(32),
    claimed_os: 'linux',
    languages,
    generator: engine === 'chromium' ? null : 'camoufox-js',
    screen: { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 },
  });
  must(answer.status === 200, 'a persona is generated', 'HTTP 200', short(answer));
  request = {
    persona_id: randomUUID(),
    fingerprint: answer.json.fingerprint,
    proxy: { server: 'http://proxy-a:3128', username: 'provider-a', password: 'e2e-only-a' },
    locale: 'en-US',
    languages,
    timezone: 'Europe/Berlin',
    geolocation: null,
    screen: answer.json.fingerprint.native.screen,
    profile_dir: 't062',
  };
}
const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
const navigation = (url) => ({ url, wait: { until: 'load' }, capture, timeout_ms: 60_000 });
const navigate = (id, url) => api('POST', `/v1/contexts/${id}/navigate`, navigation(url));
const arrived = (a) =>
  a.status === 200 && a.json?.status === 200 && a.json?.error === null && a.json?.dom_html?.includes(WORDS);
const asJudged = (a) => ({ status: a.status, code: a.code, page: a.json?.status, error: a.json?.error, body: a.json ? undefined : a.text });

async function open(what) {
  const answer = await api('POST', '/v1/contexts', request);
  must(
    answer.status === 201 && answer.json.reused === false && answer.json.context_id !== lastId,
    `${what}: the persona opens anew`,
    'HTTP 201, reused false, a new context_id',
    short(answer),
  );
  lastId = answer.json.context_id;
  return lastId;
}
async function quick(id, path, what) {
  await page(path);
  const answer = await navigate(id, SITE + path);
  check(arrived(answer), `${what}: a page loads in it`, 'HTTP 200, page status 200, no error', asJudged(answer));
  return answer;
}
async function close(id, what) {
  const answer = await api('DELETE', `/v1/contexts/${id}`);
  check(answer.status === 204, `${what}: DELETE of the idle context is 204`, 'HTTP 204', short(answer));
  check(mains().length === 0, `${what}: no browser of the persona is left once the DELETE is answered`, '0 browsers', mains().length);
}

// --- DELETE while something runs --------------------------------------------
const busyStatuses = [];
/** `begin(url)` starts the operation on the context; `judge(answer)` says whether it went as ever. */
async function during(what, path, begin, judge) {
  console.log(`==> ${engine}: DELETE during ${what}`);
  await page(path, { delay_ms: 12_000 });
  const id = await open(what);
  const operation = begin(id, SITE + path);
  await until(async () => (await seen(path)).length >= 1 || operation.done, 60, 100);
  let refused = true;
  if (operation.done || (await seen(path)).length === 0) {
    notMet(`${what}: the site was asked while the operation still ran`);
    note(short(await operation.promise));
  } else {
    const del = await api('DELETE', `/v1/contexts/${id}`);
    const still = !operation.done;
    const browsers = mains().length;
    const contexts = await inUse();
    refused = del.status !== 204;
    if (!still) {
      notMet(`${what}: the operation still ran when the DELETE was answered`);
      note(short(del));
    } else {
      busyStatuses.push(del.status);
      check(
        del.status === 409 && del.code === 'context_busy' && browsers === 1 && contexts === 1,
        `${what}: the busy context is not closed (spec 10.1), and DELETE says context_busy`,
        '409 context_busy, 1 browser, contexts_in_use 1',
        { delete: short(del), browsers, contexts_in_use: contexts },
      );
    }
    const answer = await operation.promise;
    if (del.status === 204) {
      note(`the context was closed under the operation, which answered: ${short(answer)}`);
    } else {
      const [ok, got] = judge(answer);
      check(ok, `${what}: the operation ends as it would have without the DELETE`, 'HTTP 200 and the page', got);
    }
    check((await seen(path)).length === 1, `${what}: the site was asked for the page once`, 1, (await seen(path)).length);
  }
  if (refused) {
    await quick(id, `${path}-after`, `${what}, after it`);
    await close(id, what);
  } else {
    const gone = await navigate(id, `${SITE}${path}-after`);
    check(gone.status === 404, `${what}: the closed id is unknown`, 404, short(gone));
  }
  await asBefore(what);
}

// --- the parts --------------------------------------------------------------
const first = `/${engine}-${mode}-first`;
const kept = `keep=${engine}062`;

async function ordinary() {
  console.log(`==> ${engine}: the ordinary case`);
  const initial = snapshot();
  note(`before any context: ${show(initial)}`);
  await page(first, {
    headers: { 'content-type': 'text/html; charset=utf-8', 'set-cookie': `${kept}; Max-Age=86400; Path=/` },
  });
  const id = await open('ordinary');
  const answer = await navigate(id, SITE + first);
  must(arrived(answer), 'ordinary: a page loads', 'HTTP 200, page status 200, no error', asJudged(answer));
  // Not in `worn`: there this open would already replace the browser.
  const again = mode === 'worn' ? null : await api('POST', '/v1/contexts', request);
  if (again) check(
    again.status === 201 && again.json.reused === true && again.json.context_id === id,
    'ordinary: the same request again is the same context (spec 10.1)',
    'HTTP 201, reused true, the same context_id',
    short(again),
  );
  must(
    mains().length === 1 && displays().some((d) => d.endsWith('-lock')),
    'ordinary: the try sees one browser and its display',
    '1 browser process, an X lock in /tmp',
    { mains: mains(), displays: displays(), processes: processes().map((p) => `${p.pid} ${p.ppid} ${p.name} ${p.line.slice(0, 160)}`) },
  );
  note(`with a context open: ${show(snapshot())}`);
  await close(id, 'ordinary');
  // Whatever an ordinary close leaves is the baseline; it is printed to be read.
  await sleep(5000);
  baseline = snapshot();
  note(`after the first visit (the baseline): ${show(baseline)}`);
  check(
    baseline.displays.filter((d) => d.endsWith('-lock')).length === 0 && baseline.locks.length === 0,
    'ordinary: an ordinary close leaves no X lock and no lock on the profile',
    'none',
    { displays: baseline.displays, locks: baseline.locks },
  );
  const twice = await api('DELETE', `/v1/contexts/${id}`);
  check(twice.status === 404 && twice.code === 'context_not_found', 'ordinary: a second DELETE is 404 context_not_found', '404 context_not_found', short(twice));
  const gone = await navigate(id, SITE + first);
  check(gone.status === 404 && gone.code === 'context_not_found', 'ordinary: a navigate of the closed id is 404 context_not_found', '404 context_not_found', short(gone));
}

async function cookieKept(what) {
  const id = await open(what);
  const path = `/${engine}-${mode}-cookie-${randomBytes(4).toString('hex')}`;
  await quick(id, path, what);
  const [asked] = await seen(path);
  check(
    (asked?.headers?.cookie ?? '').includes(kept),
    `${what}: the site gets the cookie of the first visit (DELETE flushes the profile)`,
    kept,
    asked?.headers?.cookie ?? 'no Cookie header',
  );
  await close(id, what);
  await asBefore(what);
}

async function openDuringOpen() {
  console.log(`==> ${engine}: during an open (its id is not known yet)`);
  const before = lastId;
  let most = 0;
  const sample = setInterval(() => (most = Math.max(most, mains().length)), 25);
  try {
    const one = start('POST', '/v1/contexts', request);
    await until(async () => one.done || (await inUse()) === 1, 60, 5);
    const two = start('POST', '/v1/contexts', request);
    const unknown = await api('DELETE', `/v1/contexts/${randomUUID()}`);
    const met = !one.done;
    check(unknown.status === 404 && unknown.code === 'context_not_found', 'open: DELETE of an unknown id meanwhile is 404', '404 context_not_found', short(unknown));
    const [a, b] = await Promise.all([one.promise, two.promise]);
    if (!met) notMet('open: the second open came while the first was under way');
    const reused = [a.json?.reused, b.json?.reused].sort();
    must(
      a.status === 201 && b.status === 201 && a.json.context_id === b.json.context_id && a.json.context_id !== before && reused[0] === false && reused[1] === true,
      'open: two opens of one persona are one context',
      'two 201 with one new context_id, reused false and true',
      { first: short(a), second: short(b) },
    );
    lastId = a.json.context_id;
    await sleep(500);
  } finally {
    clearInterval(sample);
  }
  check(most === 1, 'open: never more than one browser for the persona', 1, most);
  await quick(lastId, `/${engine}-${mode}-twice`, 'open');
  await close(lastId, 'open');
  await asBefore('open');
}

async function openDuringClose(round) {
  const what = `close ${round}`;
  console.log(`==> ${engine}: the persona again while its context closes (${round})`);
  const id = await open(what);
  await quick(id, `/${engine}-${mode}-before-${round}`, what);
  let most = 0;
  const sample = setInterval(() => (most = Math.max(most, mains().length)), 10);
  let anew;
  try {
    const closing = start('DELETE', `/v1/contexts/${id}`);
    await until(async () => closing.done || (await inUse()) === 0, 20, 2);
    const next = start('POST', '/v1/contexts', request);
    const second = start('DELETE', `/v1/contexts/${id}`);
    const asked = Date.now();
    await second.promise;
    const met = !closing.done;
    const [c, s, n] = await Promise.all([closing.promise, second.promise, next.promise]);
    if (!met) notMet(`${what}: the open and the second DELETE came while the first was under way`);
    check(c.status === 204, `${what}: DELETE is 204`, 204, short(c));
    check(s.status === 404 && s.code === 'context_not_found', `${what}: a second DELETE of the same id is 404`, '404 context_not_found', short(s));
    if (n.status === 409 && n.code === 'context_busy' && Date.now() - asked >= 15_000) {
      // Spec 10.6 allows this where the old browser takes that long to close.
      notMet(`${what}: the old browser closed within the 15 s an open waits for it`);
      return;
    }
    must(
      n.status === 201 && n.json.reused === false && n.json.context_id !== id,
      `${what}: the open beside it is a new context (spec 10.6: it waits for the old browser)`,
      'HTTP 201, reused false, a new context_id',
      short(n),
    );
    anew = n.json.context_id;
    lastId = anew;
    await sleep(500);
  } finally {
    clearInterval(sample);
  }
  check(most <= 1, `${what}: never two browsers on the persona's profile`, 'at most 1', most);
  await quick(anew, `/${engine}-${mode}-after-${round}`, what);
  await close(anew, what);
  await asBefore(what);
}

async function replacement() {
  console.log(`==> ${engine}: DELETE during an open that replaces the browser (one navigation each)`);
  const id = await open('replacement');
  await quick(id, `/${engine}-${mode}-one`, 'replacement, its first page');
  const old = mains();
  must(old.length === 1, 'replacement: one browser before it', 1, old);
  const again = start('POST', '/v1/contexts', request);
  await until(async () => again.done || mains().every((pid) => !old.includes(pid)), 40, 3);
  if (again.done) {
    notMet('replacement: the old browser was gone while the open still ran');
    note(short(again.answer));
  } else {
    const del = await api('DELETE', `/v1/contexts/${id}`);
    const still = !again.done;
    const nav = still ? await api('POST', `/v1/contexts/${id}/navigate`, navigation(`${SITE}/${engine}-${mode}-not`)) : null;
    const meanwhile = !again.done;
    if (!still) {
      notMet('replacement: the open still ran when the DELETE was answered');
      note(short(del));
    } else {
      check(
        del.status === 409 && del.code === 'context_busy',
        'replacement: DELETE is refused until the new browser is there (spec 10.6)',
        '409 context_busy',
        short(del),
      );
      if (meanwhile) {
        check(nav.status === 409 && nav.code === 'context_busy', 'replacement: so is a navigate', '409 context_busy', short(nav));
      }
    }
  }
  const answer = await again.promise;
  must(
    answer.status === 201 && answer.json.reused === false && answer.json.context_id === id,
    'replacement: the open answers with the same id and reused false (spec 10.1)',
    `HTTP 201, reused false, context_id ${id}`,
    short(answer),
  );
  // A navigate that was answered late may have worn the new browser already.
  await api('POST', '/v1/contexts', request);
  check((await inUse()) === 1 && mains().length === 1, 'replacement: one context, one browser', '1 and 1', { contexts: await inUse(), browsers: mains().length });
  await quick(id, `/${engine}-${mode}-two`, 'replacement, its new browser');
  await close(id, 'replacement');
  await asBefore('replacement');
}

try {
  const up = await until(async () => (health = (await api('GET', '/v1/health')).json)?.status === 'ok', 60, 500);
  must(up, 'the sidecar of the try answers', 'status ok', health);
  await persona();
  await ordinary();
  if (mode === 'worn') {
    await replacement();
  } else {
    await cookieKept('after the first close');
    await during(
      'a navigate',
      `/${engine}-navigate`,
      (id, url) => start('POST', `/v1/contexts/${id}/navigate`, navigation(url)),
      (a) => [arrived(a), asJudged(a)],
    );
    await during(
      'a flow',
      `/${engine}-flow`,
      (id, url) =>
        start('POST', `/v1/contexts/${id}/flow`, {
          actions: [
            { action: 'goto', url },
            { action: 'assert', selector: 'h1' },
          ],
          capture,
          timeout_ms: 90_000,
        }),
      (a) => {
        let events = [];
        try {
          events = a.text.trim().split('\n').map((line) => JSON.parse(line));
        } catch {
          return [false, short(a)];
        }
        const final = events.find((e) => e.type === 'final');
        const ok = a.status === 200 && final?.ok === true && final.result.status === 200 && final.result.dom_html?.includes(WORDS);
        return [ok, { status: a.status, lines: events.map((e) => ({ type: e.type, ok: e.ok, action: e.action, error: e.error })) }];
      },
    );
    await during(
      'a self-test',
      `/${engine}-selftest`,
      (id, url) =>
        start('POST', `/v1/contexts/${id}/selftest`, {
          expected: {
            claimed_os: 'linux',
            browser_major: Number.parseInt(health.browser_version, 10),
            timezone: 'Europe/Berlin',
            languages,
          },
          pages: [
            {
              id: 'slow',
              url,
              kind: 'generic',
              settle_ms: 0,
              rules: [{ check: 'marker', pattern: WORDS, expect: 'match', hard: true }],
            },
          ],
          timeout_ms: 60_000,
        }),
      (a) => {
        const report = a.json?.pages?.[0];
        const finding = a.json?.findings?.find((f) => f.check === 'marker');
        const ok = a.status === 200 && report?.status === 'ok' && report?.http_status === 200 && finding?.status === 'pass';
        return [ok, a.json ? { status: a.status, report, finding } : short(a)];
      },
    );
    if (busyStatuses.length > 0) {
      const listed = [204, 400, 401, 404, 500]; // sidecar/packages/contract/openapi.json, DELETE /v1/contexts/{id}
      check(
        busyStatuses.every((s) => listed.includes(s)),
        'every DELETE of a busy context answered a status the contract lists for DELETE',
        `one of ${listed.join(', ')}`,
        busyStatuses,
      );
    }
    await openDuringOpen();
    await openDuringClose(1);
    await openDuringClose(2);
    await cookieKept('at the end');
    for (const part of ['navigate', 'flow', 'selftest']) {
      const count = (await seen(`/${engine}-${part}`)).length;
      check(count === 1, `at the end: the ${part} page was never asked for again`, 1, count);
    }
  }
} catch (error) {
  if (!(error instanceof Stop)) {
    check(false, 'the client ran without an error of its own', 'no exception', error.stack ?? String(error));
  } else {
    note(`the rest needs this: ending here (${error.message})`);
  }
}
console.log('END');
process.exit(failed > 0 ? 1 : unmet > 0 ? 4 : 0);
JS
chmod a+r "${OUT}/client.mjs"

# side <mode> <engine> [more `docker run` arguments]: a sidecar of its own, set
# up as deploy/compose.yaml does, the client run in it, its lines counted.
side() {
    local mode="$1" engine="$2" name="qa3-${WORLD}-side-$2-$1" log
    shift 2
    local extra=("$@")
    if [ "${engine}" = chromium ]; then extra+=(--security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json"); fi
    log="${OUT}/${engine}-${mode}.log"
    SIDECAR_TOKEN="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')" docker run --detach --label qa3 --name "${name}" \
        --network "qa-${WORLD}_default" --read-only --tmpfs /tmp --init --shm-size 1g --no-healthcheck \
        --cap-drop ALL --security-opt no-new-privileges:true --memory 4g --cpus 2 --pids-limit 4096 \
        --volume "${name}-personas:/var/lib/kage/personas" --volume "${name}-files:/var/lib/kage/artifacts/sidecar" \
        --volume "$(realpath "${OUT}/client.mjs"):/client.mjs:ro" \
        --env "ENGINE=${engine}" --env SIDECAR_TOKEN --env SIDECAR_AUDIO=pulse --env SIDECAR_CONTEXT_IDLE_MS=900000 \
        "${extra[@]}" "kage-browser-${engine}:dev" > /dev/null || { _bench "${name} did not start"; return 1; }
    timeout 420 docker exec "${name}" node /client.mjs "${mode}" 2>&1 | tee "${log}"
    _held=$((_held + $(grep -c '^PASS ' "${log}")))
    _unmet=$((_unmet + $(grep -c '^NOT MET ' "${log}")))
    local bad
    bad="$(grep -c '^FAIL ' "${log}")"
    _failed=$((_failed + bad))
    if [ "${bad}" -gt 0 ]; then touch "${OUT}/.failed"; fi
    if ! grep -qx END "${log}"; then fail "${engine} ${mode}: the client ran to its end" "$(tail -n 20 "${log}")"; fi
    equal "${engine} ${mode}: the sidecar is still running" "$(docker inspect --format '{{.State.Running}}' "${name}")" true
    if [ "${bad}" -gt 0 ] || ! grep -qx END "${log}"; then
        echo "==> the sidecar's last lines (${engine} ${mode})"
        docker logs "${name}" 2>&1 | tail -n 60 | cut -c 1-600
    fi
    docker logs "${name}" > "${OUT}/${engine}-${mode}-sidecar.log" 2>&1
    docker rm --force "${name}" > /dev/null 2>&1
    docker volume rm "${name}-personas" "${name}-files" > /dev/null 2>&1
}

for engine in chromium firefox; do
    side main "${engine}"
    side worn "${engine}" --env SIDECAR_MAX_PAGES_PER_BROWSER=1
done
finish
