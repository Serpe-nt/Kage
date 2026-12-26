#!/usr/bin/env bash
# try: each sidecar alone: two calls on one context and two opens of one persona at once: busy, conflict, reused, nothing twice
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

# The sidecar is one of the try's own, set up as deploy/compose.yaml does, on
# the world's network. Its caller runs inside its container, so that it can
# count the browsers and displays that are there. The world gives the proxies
# and the sites.
up || exit 3

flow_page='<!doctype html><html><head><meta charset="utf-8"><title>Flow</title><script>function go(){fetch("/clicked"+location.search)}</script></head><body><h1>Flow</h1><p>A page with a button.</p><button id="b" type="button" style="font-size:24px;padding:20px" onclick="go()">Press here</button></body></html>'
program() { # host path delay_ms title [body]
    local body="${5:-<!doctype html><html><head><meta charset=\"utf-8\"><title>$4</title></head><body><h1>$4</h1><p>A page with some words on it.</p></body></html>}"
    page "$(jq --null-input --compact-output --arg host "$1" --arg path "$2" --argjson delay "$3" --arg body "${body}" \
        '{host: $host, path: $path, delay_ms: $delay, body: $body, headers: {"content-type": "text/html; charset=utf-8", "cache-control": "no-store"}}')"
}
for host in page-a.test page-b.test; do
    program "${host}" /fast 0 Fast || exit 3
    program "${host}" /mid 1500 Mid || exit 3
    program "${host}" /slow 8000 Slow || exit 3
    program "${host}" /flow 0 Flow "${flow_page}" || exit 3
    program "${host}" /clicked 0 Clicked || exit 3
done

cat > "${OUT}/client.mjs" << 'JS'
// Runs inside the sidecar's container: node /try.mjs. Prints PASS, FAIL, NOT MET and END lines.
import http from 'node:http';
import fs from 'node:fs';

const { ENGINE, SEED, PERSONA, HOST, PROXY, OTHER_PROXY, SIDECAR_TOKEN } = process.env;
const ORIGIN = `http://${HOST}:8091`;
const say = (line) => process.stdout.write(`${line}\n`);
const brief = (value) =>
  (JSON.stringify(value, (key, v) => (typeof v === 'string' && v.length > 120 ? `${v.slice(0, 120)}...` : v)) ?? 'undefined')
    .replace(/\s+/g, ' ')
    .slice(0, 900);
function check(ok, what, expected, came) {
  if (ok) say(`PASS ${ENGINE}: ${what}`);
  else say(`FAIL ${ENGINE}: ${what} :: expected: ${expected}; came: ${brief(came)}`);
  return Boolean(ok);
}
const notMet = (what) => say(`NOT MET ${ENGINE}: ${what}`);
const note = (text) => say(`     ${ENGINE}: ${text}`);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function call(method, route, body, onLine) {
  return new Promise((resolve) => {
    const data = body === undefined ? undefined : JSON.stringify(body);
    const headers = { 'x-kage-sidecar-token': SIDECAR_TOKEN, connection: 'close' };
    if (data !== undefined) {
      headers['content-type'] = 'application/json';
      headers['content-length'] = Buffer.byteLength(data);
    }
    const request = http.request({ host: '127.0.0.1', port: 8090, method, path: route, headers, agent: false }, (res) => {
      let text = '';
      let unread = '';
      const lines = [];
      const hooks = [];
      const flowing = res.statusCode === 200 && String(res.headers['content-type']).includes('ndjson');
      res.setEncoding('utf8');
      res.on('data', (chunk) => {
        if (!flowing) {
          text += chunk;
          return;
        }
        const parts = (unread + chunk).split('\n');
        unread = parts.pop();
        for (const part of parts.filter(Boolean)) {
          const line = JSON.parse(part);
          lines.push(line);
          if (onLine)
            hooks.push(
              Promise.resolve(onLine(line)).catch((error) => say(`FAIL ${ENGINE}: what was done beside a flow broke off :: ${String(error).slice(0, 600)}`)),
            );
        }
      });
      res.on('end', async () => {
        await Promise.all(hooks);
        let parsed = text;
        try {
          parsed = JSON.parse(text);
        } catch {}
        resolve({ status: res.statusCode, body: flowing ? lines : parsed, code: flowing ? undefined : parsed?.code });
      });
      res.on('error', (error) => resolve({ status: 0, body: error.message }));
    });
    request.on('error', (error) => resolve({ status: 0, body: error.message }));
    request.setTimeout(150_000, () => request.destroy(new Error('no answer within 150 s')));
    request.end(data);
  });
}
// A call that is under way, and whether it has been answered.
function track(promise) {
  const tracked = { done: false, answer: null };
  tracked.answer = promise.then((answer) => {
    tracked.done = true;
    return answer;
  });
  return tracked;
}
const short = (a) => (a.status === 200 || a.status === 201 || a.status === 204 ? { status: a.status } : { status: a.status, body: a.body });
const busy = (a) => a.status === 409 && a.code === 'context_busy';

// The site's own word: how often it was asked for that address.
function siteLog() {
  return new Promise((resolve, reject) => {
    http
      .get('http://qa.kage.test:8091/__log', { agent: false }, (res) => {
        let text = '';
        res.setEncoding('utf8');
        res.on('data', (chunk) => (text += chunk));
        res.on('end', () => resolve(JSON.parse(text)));
      })
      .on('error', reject);
  });
}
const asked = async (address) => (await siteLog()).filter((e) => e.host === HOST && e.url === address).length;
async function until(test, ms) {
  const end = Date.now() + ms;
  for (;;) {
    if (await test()) return true;
    if (Date.now() > end) return false;
    await sleep(100);
  }
}

// What runs in the container: browsers (their first process) and X displays.
function processes() {
  const found = { browsers: 0, displays: 0, names: [] };
  for (const pid of fs.readdirSync('/proc').filter((name) => /^\d+$/.test(name))) {
    let line = '';
    try {
      line = fs.readFileSync(`/proc/${pid}/cmdline`, 'utf8').replace(/\0/g, ' ');
    } catch {
      continue;
    }
    const program = (line.split(' ')[0] ?? '').split('/').pop();
    if (!program) continue;
    found.names.push(program);
    if (program === 'Xvfb') found.displays += 1;
    if (ENGINE === 'chromium' && /chrome/.test(program) && line.includes('--user-data-dir=') && !line.includes('--type=')) found.browsers += 1;
    if (ENGINE === 'firefox' && /camoufox|firefox/.test(program) && line.includes('-profile') && !line.includes('-contentproc')) found.browsers += 1;
  }
  return found;
}

const health = async () => (await call('GET', '/v1/health')).body;
async function opens() {
  const text = String((await call('GET', '/v1/metrics')).body);
  const count = (result) =>
    Number(new RegExp(`^sidecar_context_opens_total\\{[^}]*result="${result}"[^}]*\\} (\\d+)`, 'm').exec(text)?.[1] ?? Number.NaN);
  return { opened: count('opened'), reused: count('reused'), refused: count('refused'), failed: count('failed') };
}
const rose = (before, after) => Object.fromEntries(Object.keys(before).map((key) => [key, after[key] - before[key]]));

const proxyOf = (letter) => ({ server: `http://proxy-${letter}:3128`, username: `provider-${letter}`, password: `e2e-only-${letter}` });
async function opening() {
  const generated = await call('POST', '/v1/personas/generate', {
    seed: SEED,
    claimed_os: ENGINE === 'chromium' ? 'linux' : 'windows',
    languages: ['en-GB', 'en'],
    generator: ENGINE === 'chromium' ? null : 'camoufox-js',
  });
  if (generated.status !== 200) throw new Error(`generate: ${brief(generated)}`);
  return {
    persona_id: PERSONA,
    fingerprint: generated.body.fingerprint,
    proxy: proxyOf(PROXY),
    locale: 'en-GB',
    languages: ['en-GB', 'en'],
    timezone: 'Europe/London',
    geolocation: null,
    screen: generated.body.summary.screen,
    profile_dir: `personas/${PERSONA}`,
  };
}

const open = (request) => call('POST', '/v1/contexts', request);
const close = (id) => call('DELETE', `/v1/contexts/${id}`);
const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
const navigate = (id, address) =>
  call('POST', `/v1/contexts/${id}/navigate`, { url: `${ORIGIN}${address}`, wait: { until: 'load' }, capture, timeout_ms: 60_000 });
const exported = (id) => call('POST', `/v1/contexts/${id}/state/export`, { origin: ORIGIN });
const cookie = (name) => ({
  domain: HOST,
  host_only: true,
  path: '/',
  name,
  value: '1',
  secure: false,
  http_only: false,
  same_site: 'lax',
  expires_at: new Date(Date.now() + 30 * 86_400_000).toISOString(),
});
const imported = (id, name) => call('POST', `/v1/contexts/${id}/state/import`, { origin: ORIGIN, cookies: [cookie(name)] });
const flow = (id, actions, onLine) => call('POST', `/v1/contexts/${id}/flow`, { actions, capture, timeout_ms: 90_000 }, onLine);
const goto = (address) => ({ action: 'goto', url: `${ORIGIN}${address}` });
const permit = (id, value) => call('POST', `/v1/contexts/${id}/flow/permit`, { permit: value });

const titles = { '/fast': 'Fast', '/mid': 'Mid', '/slow': 'Slow', '/flow': 'Flow' };
const arrived = (a, address) =>
  a.status === 200 &&
  a.body.error === null &&
  a.body.status === 200 &&
  a.body.final_url === `${ORIGIN}${address}` &&
  a.body.title === titles[address.split('?')[0]] &&
  String(a.body.dom_html).includes(`<h1>${a.body.title}</h1>`);
const page = (a) =>
  a.status === 200 ? { status: 200, page: { status: a.body.status, final_url: a.body.final_url, title: a.body.title, error: a.body.error } } : short(a);
const flowOk = (a) => a.status === 200 && a.body.at(-1)?.type === 'final' && a.body.at(-1).ok === true;
const flowBrief = (a) =>
  a.status === 200 ? { status: 200, lines: a.body.map((l) => ({ type: l.type, index: l.index, ok: l.ok, error: l.error })) } : short(a);
const names = async (id) => {
  const answer = await exported(id);
  if (answer.status !== 200) throw new Error(`export: ${brief(short(answer))}`);
  return answer.body.cookies.map((c) => c.name);
};

// While something runs on the context, everything else is asked of it.
async function beside(id, request, tag, what, stillUnderWay) {
  const before = await opens();
  const answers = {
    navigate: await navigate(id, `/fast?${tag}-nav`),
    export: await exported(id),
    import: await imported(id, `${tag}cookie`),
    flow: await flow(id, [goto(`/fast?${tag}-flow`)]),
    delete: await close(id),
    same: await open(request),
    other: await open({ ...request, timezone: 'Europe/Paris' }),
  };
  if (!stillUnderWay()) {
    notMet(`${what} was over before the other calls had their answers`);
    return false;
  }
  for (const [name, label] of [['navigate', 'a second navigate'], ['export', 'a state export'], ['import', 'a state import'], ['flow', 'a second flow'], ['delete', 'a close']]) {
    check(busy(answers[name]), `${label} while ${what} is under way is refused context_busy`, '409 context_busy', short(answers[name]));
  }
  check(
    answers.same.status === 201 && answers.same.body.reused === true && answers.same.body.context_id === id,
    `the same open while ${what} is under way answers with the open context, reused`,
    `201, reused true, context ${id}`,
    answers.same.status === 201 ? { status: 201, reused: answers.same.body.reused, context_id: answers.same.body.context_id } : short(answers.same),
  );
  check(
    answers.other.status === 409 && answers.other.code === 'context_conflict',
    `an open with another timezone while ${what} is under way is refused context_conflict`,
    '409 context_conflict',
    short(answers.other),
  );
  const more = rose(before, await opens());
  check(
    more.opened === 0 && more.reused === 1 && more.refused === 1 && more.failed === 0,
    `the two opens beside ${what} are counted as one reused and one refused, none opened`,
    'opened 0, reused 1, refused 1, failed 0',
    more,
  );
  return true;
}

async function main() {
  const request = await opening();
  const none = processes();

  // --- the ordinary case ---------------------------------------------------
  const first = await open(request);
  if (!check(first.status === 201 && first.body.reused === false, 'ordinary open', '201, reused false', short(first))) return;
  let id = first.body.context_id;
  const plain = await navigate(id, '/fast?o');
  if (!check(arrived(plain, '/fast?o'), 'ordinary navigate', 'the page', page(plain))) return;
  const put = await imported(id, 'ocookie');
  if (!check(put.status === 200 && put.body.imported === 1 && (await names(id)).includes('ocookie'), 'ordinary import and export', 'imported 1, and the export has it', put.body)) return;
  const plainFlow = await flow(id, [goto('/fast?oflow')]);
  if (!check(flowOk(plainFlow), 'ordinary flow', 'a final line with ok true', flowBrief(plainFlow))) return;
  const one = processes();
  const counted = one.browsers >= 1 && one.displays >= none.displays;
  if (!counted) notMet(`the count sees no browser while a context is open (processes: ${[...new Set(one.names)].join(',')}): browsers are not counted`);
  else note(`one open context is ${one.browsers} browser process(es) and ${one.displays} display(s); before it: ${none.browsers} and ${none.displays}`);
  const sameCount = (what) => {
    if (!counted) return;
    const now = processes();
    check(now.browsers === one.browsers && now.displays === one.displays, what, `${one.browsers} browser(s), ${one.displays} display(s)`, { browsers: now.browsers, displays: now.displays });
  };

  // --- a navigate under way, and everything else ---------------------------
  const slow = track(navigate(id, '/slow?p1'));
  await until(async () => slow.done || (await asked('/slow?p1')) >= 1, 60_000);
  if (slow.done || (await asked('/slow?p1')) < 1) notMet('the first navigate was never seen on its way');
  else await beside(id, request, 'p1', 'a navigate', () => !slow.done);
  const slowAnswer = await slow.answer;
  check(arrived(slowAnswer, '/slow?p1'), 'the first navigate is not disturbed', 'its page', page(slowAnswer));
  check((await asked('/slow?p1')) === 1, 'the site was asked once for the first navigate', 1, await asked('/slow?p1'));
  const refusedSeen = [await asked('/fast?p1-nav'), await asked('/fast?p1-flow')];
  check(refusedSeen.join() === '0,0', 'the site was never asked by the refused navigate and flow', '0,0', refusedSeen);
  const after1 = await names(id);
  check(!after1.includes('p1cookie'), 'the refused import put nothing into the context', 'no p1cookie', after1);

  // --- at the same moment ---------------------------------------------------
  const wrong = [];
  for (let i = 0; i < 6; i += 1) {
    const paths = [`/mid?two${i}a`, `/mid?two${i}b`];
    const answers = await Promise.all(paths.map((path) => navigate(id, path)));
    const seen = [await asked(paths[0]), await asked(paths[1])];
    const won = answers.findIndex((a, n) => arrived(a, paths[n]));
    const lost = 1 - won;
    if (won < 0 || !busy(answers[lost]) || seen[won] !== 1 || seen[lost] !== 0) wrong.push({ round: i, answers: answers.map(page), seen });
  }
  check(wrong.length === 0, 'two navigates at once, 6 rounds: one has its page (asked once), the other context_busy (never asked)', 'every round so', wrong.slice(0, 3));

  const badExport = [];
  const exportTally = { both: 0, exportRefused: 0, navigateRefused: 0 };
  for (let i = 0; i < 10; i += 1) {
    const path = `/mid?exp${i}`;
    let nav;
    let exp;
    if (i % 2 === 0) [nav, exp] = await Promise.all([navigate(id, path), exported(id)]);
    else [exp, nav] = await Promise.all([exported(id), navigate(id, path)]);
    const seen = await asked(path);
    const navRight = arrived(nav, path) ? seen === 1 : busy(nav) && seen === 0;
    const expRight = (exp.status === 200 && exp.body.cookies.some((c) => c.name === 'ocookie')) || busy(exp);
    if (!navRight || !expRight || (busy(nav) && busy(exp))) badExport.push({ round: i, navigate: page(nav), export: short(exp), seen });
    else if (busy(nav)) exportTally.navigateRefused += 1;
    else if (busy(exp)) exportTally.exportRefused += 1;
    else exportTally.both += 1;
  }
  note(`navigate and export at once, 10 rounds: ${JSON.stringify(exportTally)}`);
  check(badExport.length === 0, 'a navigate and an export at once, 10 rounds: each is done whole or context_busy, never both refused', 'every round so', badExport.slice(0, 3));

  const badImport = [];
  const importTally = { both: 0, importRefused: 0, flowRefused: 0 };
  for (let i = 0; i < 10; i += 1) {
    const path = `/mid?imp${i}`;
    const name = `r${i}cookie`;
    let imp;
    let run;
    if (i % 2 === 0) [imp, run] = await Promise.all([imported(id, name), flow(id, [goto(path)])]);
    else [run, imp] = await Promise.all([flow(id, [goto(path)]), imported(id, name)]);
    const seen = await asked(path);
    const has = (await names(id)).includes(name);
    const impRight = (imp.status === 200 && imp.body.imported === 1 && has) || (busy(imp) && !has);
    const runRight = (flowOk(run) && seen === 1) || (busy(run) && seen === 0);
    if (!impRight || !runRight || (busy(imp) && busy(run))) badImport.push({ round: i, import: short(imp), flow: flowBrief(run), seen, cookie: has });
    else if (busy(imp)) importTally.importRefused += 1;
    else if (busy(run)) importTally.flowRefused += 1;
    else importTally.both += 1;
  }
  note(`import and flow at once, 10 rounds: ${JSON.stringify(importTally)}`);
  check(badImport.length === 0, 'an import and a flow at once, 10 rounds: each is done whole or context_busy with nothing done, never both refused', 'every round so', badImport.slice(0, 3));

  // --- a flow under way, held before its first act --------------------------
  let held = false;
  let over = false;
  const running = await flow(id, [goto('/flow?h'), { action: 'click', selector: '#b' }], async (line) => {
    if (line.type === 'final') over = true;
    if (line.type !== 'acts') return;
    const began = Date.now();
    held = true;
    const met = await beside(id, request, 'h', 'a flow that waits to act', () => !over && Date.now() - began < 9_000);
    if (met) check((await asked('/clicked?h')) === 0, 'the flow had not acted while the other calls were made', 0, await asked('/clicked?h'));
    const let_ = await permit(id, line.permit);
    if (met) check(let_.status === 200 && let_.body.taken === true, 'the permit is taken while the context is busy with the flow', '200, taken true', let_.body);
  });
  if (!held) notMet(`the flow never asked to act: ${brief(flowBrief(running))}`);
  else {
    const steps = running.status === 200 ? running.body.filter((l) => l.type === 'step') : [];
    check(flowOk(running) && steps.map((s) => s.index).join() === '0,1' && steps.every((s) => s.ok), 'the flow is not disturbed: two steps, each once, and ok', 'steps 0,1 ok and a final ok', flowBrief(running));
    await until(async () => (await asked('/clicked?h')) >= 1, 10_000);
    await sleep(1_000);
    const seen = { flow: await asked('/flow?h'), clicked: await asked('/clicked?h'), refusedNavigate: await asked('/fast?h-nav'), refusedFlow: await asked('/fast?h-flow') };
    check(
      seen.flow === 1 && seen.clicked === 1 && seen.refusedNavigate === 0 && seen.refusedFlow === 0,
      'the site saw the flow once, its click once, and nothing of the refused calls',
      'flow 1, clicked 1, the refused 0',
      seen,
    );
    const after3 = await names(id);
    check(!after3.includes('hcookie'), 'the import refused beside the flow put nothing into the context', 'no hcookie', after3);
  }
  sameCount('after all of it there is still the one browser and its display');

  const gone = async (what) => {
    const closed = await close(id);
    const ok = closed.status === 204 && (await until(() => processes().browsers <= none.browsers, 20_000));
    return check(ok && (await health()).contexts_in_use === 0, what, '204, no context, no browser left', { closed: short(closed), browsers: processes().browsers, health: await health() });
  };

  // --- two equal opens at once ----------------------------------------------
  for (let round = 1; round <= 3; round += 1) {
    if (!(await gone(`the context closes before the equal opens of round ${round}`))) return;
    const before = await opens();
    const both = await Promise.all([open(request), open(request)]);
    const more = rose(before, await opens());
    const good = both.every((a) => a.status === 201);
    const seen = both.map((a) => (a.status === 201 ? { status: 201, reused: a.body.reused, context_id: a.body.context_id } : short(a)));
    check(
      good && both[0].body.context_id === both[1].body.context_id && both.map((a) => a.body.reused).sort().join() === 'false,true',
      `two equal opens at once, round ${round}: one context, one answer reused and one not`,
      '201 twice, the same context_id, reused false and true',
      seen,
    );
    check(more.opened === 1 && more.reused === 1 && more.refused === 0 && more.failed === 0, `round ${round}: counted as one opened and one reused`, 'opened 1, reused 1', more);
    const inUse = (await health()).contexts_in_use;
    check(inUse === 1, `round ${round}: one context in use`, 1, inUse);
    sameCount(`round ${round}: one browser and one display, not two`);
    const made = both.find((a) => a.status === 201);
    if (!made) return;
    id = made.body.context_id;
    const used = await navigate(id, `/fast?eq${round}`);
    check(arrived(used, `/fast?eq${round}`), `round ${round}: the context serves`, 'the page', page(used));
  }

  // --- two opens that differ in one field, at once ---------------------------
  const profile = (dir) => `/var/lib/kage/personas/${dir}`;
  const variants = {
    timezone: { timezone: 'Europe/Paris' },
    locale: { locale: 'en-US' },
    profile_dir: { profile_dir: `personas/${PERSONA}-other` },
    proxy: { proxy: proxyOf(OTHER_PROXY) },
  };
  let turn = 0;
  for (const [field, change] of Object.entries(variants)) {
    if (!(await gone(`the context closes before the opens that differ in ${field}`))) return;
    const pair = [request, { ...request, ...change }];
    if (turn % 2 === 1) pair.reverse();
    turn += 1;
    const before = await opens();
    const answers = await Promise.all(pair.map(open));
    const more = rose(before, await opens());
    const won = answers.findIndex((a) => a.status === 201);
    const lost = 1 - won;
    const seen = answers.map((a) => (a.status === 201 ? { status: 201, reused: a.body.reused, timezone: a.body.applied?.timezone } : short(a)));
    const good = check(
      won >= 0 && answers[won].body.reused === false && answers[lost].status === 409 && answers[lost].code === 'context_conflict',
      `two opens that differ in ${field}, at once: one opens, the other is refused context_conflict`,
      '201 reused false, and 409 context_conflict',
      seen,
    );
    if (!good) return;
    id = answers[won].body.context_id;
    check(answers[won].body.applied.timezone === pair[won].timezone, `${field}: the open context has the timezone of the request that won`, pair[won].timezone, answers[won].body.applied.timezone);
    check(more.opened === 1 && more.refused === 1 && more.reused === 0 && more.failed === 0, `${field}: counted as one opened and one refused`, 'opened 1, refused 1', more);
    const inUse = (await health()).contexts_in_use;
    check(inUse === 1, `${field}: one context in use`, 1, inUse);
    sameCount(`${field}: one browser and one display`);
    if (field === 'profile_dir') {
      if (pair[lost].profile_dir === request.profile_dir) note('the other profile folder won, so no refused one is looked for');
      else if (!fs.existsSync(profile(request.profile_dir))) notMet('the profile folder is not where it is looked for');
      else check(!fs.existsSync(profile(pair[lost].profile_dir)), 'the refused open made no profile folder', 'no folder', 'a folder');
    }
    const again = await open(pair[won]);
    check(again.status === 201 && again.body.reused === true && again.body.context_id === id, `${field}: the winner's request again is answered reused`, '201, reused true, the same context', short(again).body ?? again.body);
    const other = await open(pair[lost]);
    check(other.status === 409 && other.code === 'context_conflict', `${field}: the loser's request again is still context_conflict`, '409 context_conflict', short(other));
    const used = await navigate(id, `/fast?diff-${field}`);
    check(arrived(used, `/fast?diff-${field}`), `${field}: the context serves`, 'the page', page(used));
  }
  await gone('the last context closes');
}

try {
  await main();
} catch (error) {
  say(`FAIL ${ENGINE}: the client broke off :: ${String(error?.stack ?? error).replace(/\s+/g, ' ').slice(0, 900)}`);
}
say('END');
process.exit(0);
JS
chmod a+r "${OUT}/client.mjs"

SIDECAR_TOKEN="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
export SIDECAR_TOKEN

cleanup() {
    local engine
    for engine in chromium firefox; do
        docker rm --force "qa3-071-${engine}" > /dev/null 2>&1
        docker volume rm --force "qa3-071-${engine}-personas" "qa3-071-${engine}-artifacts" > /dev/null 2>&1
    done
}
trap cleanup EXIT

scrubbed_log() { docker logs "$1" 2>&1 | sed "s/${SIDECAR_TOKEN}/<token>/g; s/e2e-only-[a-c]/<password>/g"; }

one_engine() {
    local engine="$1" name="qa3-071-$1" own=() line rest ended=0 failed_before="${_failed}"
    export ENGINE="${engine}" HOST="$2" PROXY="$3" OTHER_PROXY="$4"
    SEED="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
    PERSONA="$(cat /proc/sys/kernel/random/uuid)"
    export SEED PERSONA
    note "==> ${engine} (seed ${SEED})"

    if [ "${engine}" = chromium ]; then own=(--security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json"); fi
    docker volume create "${name}-personas" > /dev/null
    docker volume create "${name}-artifacts" > /dev/null
    docker run --detach --label qa3 --name "${name}" --network "qa-${WORLD}_default" \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true "${own[@]}" \
        --init --shm-size 1g --tmpfs /tmp --memory 4g --cpus 2 --pids-limit 4096 --no-healthcheck \
        --volume "${name}-personas:/var/lib/kage/personas" --volume "${name}-artifacts:/var/lib/kage/artifacts/sidecar" \
        --volume "$(realpath "${OUT}/client.mjs"):/try.mjs:ro" \
        --env SIDECAR_TOKEN --env SIDECAR_CONTEXT_IDLE_MS=360000 --env SIDECAR_MAX_CONTEXTS=3 \
        "kage-browser-${engine}:dev" > /dev/null || { _bench "the ${engine} sidecar did not start"; return; }
    until_true 90 "the ${engine} sidecar answers its health check" docker exec "${name}" node dist/healthcheck.js
    if [ "${HELD}" != true ]; then
        scrubbed_log "${name}" | tail -n 30 | cut -c 1-400
        return
    fi

    while IFS= read -r line; do
        case "${line}" in
        "PASS "*) pass "${line#PASS }" ;;
        "FAIL "*)
            rest="${line#FAIL }"
            fail "${rest%% :: *}" "${rest#* :: }"
            ;;
        "NOT MET "*) not_met "${line#NOT MET }" ;;
        END) ended=1 ;;
        *) echo "${line}" ;;
        esac
    done < <(timeout 700 docker exec --env ENGINE --env SEED --env PERSONA --env HOST --env PROXY --env OTHER_PROXY \
        "${name}" node /try.mjs 2>&1)

    equal "${engine}: the client ran to its end" "${ended}" 1
    equal "${engine}: the sidecar ran through" "$(docker inspect --format '{{.State.Running}}' "${name}")" true
    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "${engine}: the sidecar's last lines:"
        scrubbed_log "${name}" | tail -n 40 | cut -c 1-400 | sed 's/^/     | /'
    fi
    docker rm --force "${name}" > /dev/null 2>&1
}

one_engine chromium page-a.test a c
one_engine firefox page-b.test b c
finish
