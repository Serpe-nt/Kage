// try: a caller's connection to a sidecar is cut in each kind of flow step (goto, type, click, wait_for, pdf) and around the permit; both engines
// package: server
// limit: 30m
/**
 * The real server on a real socket, the real browsers, a site of the try's own
 * behind the test proxy. A cut destroys the caller's connection. What counts is
 * what the site saw afterwards, what `/flow/permit` answers, and that the
 * context takes the next flow.
 */
import { randomBytes, randomUUID } from 'node:crypto';
import { mkdtemp } from 'node:fs/promises';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { TOKEN_HEADER } from '@kage/contract';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { buildApp } from './app.js';
import { loadEngine } from './engine-loader.js';

const TOKEN = randomBytes(24).toString('hex');
const HOST = 'http://fixture.kage.test';
const TEXT = 'the quick brown fox jumps over the lazy dog and runs back to see who has noticed it';
const NO_CAPTURE = { dom: false, raw: false, xhr: null, console: false, screenshot: null, pdf: null };

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

// --- the site ---------------------------------------------------------------

/** Every request the site got, oldest first. */
const seen: string[] = [];
const count = (address: string) => seen.filter((url) => url === address).length;
/** What the page `/<key>/form` reported of its field, in order of arrival. */
const typed = (key: string) =>
  seen
    .filter((url) => url.startsWith(`/${key}/input?v=`))
    .map((url) => decodeURIComponent(url.slice(url.indexOf('=') + 1)));

function pageOf(key: string, name: string): string {
  const head = `<!doctype html><meta charset=utf-8><title>${key} ${name}</title><h1>${key} ${name}</h1><p>A page with some words on it, to be read.</p>`;
  if (name === 'form') {
    return `${head}<p><input id=i size=100 autocomplete=off></p><p><button id=b style="padding:20px 60px">go</button></p>
<script>
document.getElementById('i').addEventListener('input', (e) => navigator.sendBeacon('/${key}/input?v=' + encodeURIComponent(e.target.value)));
document.getElementById('b').addEventListener('click', () => navigator.sendBeacon('/${key}/click'));
</script>`;
  }
  if (name === 'late') {
    // The element a step waits for comes 8 s after the page.
    return `${head}<script>
setTimeout(() => {
  document.body.insertAdjacentHTML('beforeend', '<button id=late style="padding:20px 60px">late</button>');
  document.getElementById('late').addEventListener('click', () => navigator.sendBeacon('/${key}/click'));
  navigator.sendBeacon('/${key}/appeared');
}, 8000);
</script>`;
  }
  if (name === 'print') {
    // A print that takes 4 s, and says when it begins.
    return `${head}<script>
addEventListener('beforeprint', () => {
  navigator.sendBeacon('/${key}/printing');
  const end = Date.now() + 4000;
  while (Date.now() < end) {}
});
</script>`;
  }
  return head;
}

let site: http.Server;
let proxy: Awaited<ReturnType<typeof startTestProxy>>;
let root = '';

beforeAll(async () => {
  site = http.createServer((request, response) => {
    const url = request.url ?? '/';
    seen.push(url);
    request.resume();
    const [, key = '', name = ''] = new URL(url, HOST).pathname.split('/');
    if (request.method === 'POST' || name === '') {
      response.writeHead(204).end();
      return;
    }
    const answer = () => {
      response.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
      response.end(pageOf(key, name));
    };
    if (name === 'slow') {
      setTimeout(answer, 8000);
    } else {
      answer();
    }
  });
  await new Promise<void>((resolve) => site.listen(0, '127.0.0.1', resolve));
  proxy = await startTestProxy({ httpPort: (site.address() as AddressInfo).port });
  root = await mkdtemp(path.join(tmpdir(), 'kage-qa3-061-'));
}, 60_000);

afterAll(async () => {
  try {
    await proxy.stop();
    site.closeAllConnections();
    site.close();
  } finally {
    await removeTempFolder(root);
  }
}, 120_000);

// --- the caller -------------------------------------------------------------

type Line = Record<string, unknown>;

interface Run {
  readonly lines: Line[];
  status: number | null;
  ended: boolean;
  /** Destroys the caller's connection. */
  cut(): void;
}

async function scenario(engineName: 'chromium' | 'firefox'): Promise<void> {
  // Both engines ask the one site for the same addresses.
  seen.length = 0;
  const failed: string[] = [];
  const unmet: string[] = [];
  let held = 0;
  const serverLog: string[] = [];
  const say = (text: string) => console.log(text);
  const note = (text: string) => say(`     ${engineName}: ${text}`);
  const check = (what: string, ok: boolean, expected: string, got: unknown) => {
    say(`${ok ? 'PASS' : 'FAIL'} ${engineName}: ${what} | expected: ${expected} | got: ${JSON.stringify(got)}`);
    if (ok) held += 1;
    else failed.push(what);
  };
  const notMet = (what: string) => {
    say(`NOT MET ${engineName}: ${what}`);
    unmet.push(what);
  };

  const logged = (level: string) => (fields: Record<string, unknown>, message: string) => {
    serverLog.push(`engine ${level}: ${message} ${JSON.stringify(fields).slice(0, 300)}`);
  };
  const engine = await loadEngine(engineName, {
    personasDir: path.join(root, `personas-${engineName}`),
    gl: 'llvmpipe',
    selftestPages: [],
    log: { info: () => undefined, warn: logged('warn'), error: logged('error') },
  });
  const app = buildApp({
    engine,
    token: TOKEN,
    artifactsDir: path.join(root, `artifacts-${engineName}`),
    maxContexts: 4,
    contextIdleMs: 900_000,
    maxPagesPerBrowser: 500,
    processMetrics: false,
    logLevel: 'info',
    logStream: { write: (line: string) => void serverLog.push(line.trimEnd()) },
  });
  const origin = await app.server.listen({ host: '127.0.0.1', port: 0 });
  const port = Number(new URL(origin).port);
  const headers = { [TOKEN_HEADER]: TOKEN, 'content-type': 'application/json' };

  const call = async (method: string, address: string, body?: unknown) => {
    const response = await fetch(`${origin}${address}`, {
      method,
      headers: body === undefined ? { [TOKEN_HEADER]: TOKEN } : headers,
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      signal: AbortSignal.timeout(120_000),
    });
    const text = await response.text();
    return { status: response.status, json: (text === '' ? {} : JSON.parse(text)) as Line };
  };

  const until = async (ms: number, what: () => boolean | Promise<boolean>, every = 50) => {
    const end = Date.now() + ms;
    while (!(await what())) {
      if (Date.now() > end) return false;
      await sleep(every);
    }
    return true;
  };

  function flow(context: string, actions: Line[]): Run {
    const data = JSON.stringify({ actions, capture: NO_CAPTURE, timeout_ms: 150_000 });
    let text = '';
    const request = http.request(
      { host: '127.0.0.1', port, method: 'POST', path: `/v1/contexts/${context}/flow`, headers, agent: false },
      (response) => {
        run.status = response.statusCode ?? null;
        response.setEncoding('utf8');
        response.on('data', (chunk: string) => {
          text += chunk;
          const parts = text.split('\n');
          text = parts.pop() ?? '';
          for (const part of parts) if (part !== '') run.lines.push(JSON.parse(part) as Line);
        });
        response.on('error', () => undefined);
        response.on('close', () => {
          if (run.status !== 200 && text !== '') run.lines.push({ type: 'refused', body: text });
          run.ended = true;
        });
      },
    );
    const run: Run = {
      lines: [],
      status: null,
      ended: false,
      cut: () => {
        request.destroy();
      },
    };
    request.on('error', () => {
      run.ended = true;
    });
    request.end(data);
    return run;
  }

  const stepLine = (run: Run, index: number) =>
    run.lines.find((line) => line['type'] === 'step' && line['index'] === index);
  const short = (run: Run) =>
    run.lines.map((line) =>
      line['type'] === 'step'
        ? { step: line['index'], ok: line['ok'], ms: line['duration_ms'], error: line['error'] }
        : { type: line['type'], ok: line['ok'], body: line['body'] },
    );
  const goto = (address: string) => ({ action: 'goto', url: `${HOST}${address}`, timeout_ms: 30_000 });

  // --- contexts ---------------------------------------------------------------

  const screen = { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 };
  const languages = ['en-US', 'en'];
  const generated = await call('POST', '/v1/personas/generate', {
    seed: 'ab'.repeat(32),
    claimed_os: 'linux',
    languages,
    generator: engineName === 'firefox' ? 'camoufox-js' : null,
    screen,
  });
  const persona = generated.json as { fingerprint: Line; summary: { screen: Line } };
  let opening: Line = {};
  let id = '';
  const open = async () => {
    const personaId = randomUUID();
    opening = {
      persona_id: personaId,
      fingerprint: persona.fingerprint,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'en-US',
      languages,
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: persona.summary.screen,
      profile_dir: `personas/${personaId}`,
    };
    const opened = await call('POST', '/v1/contexts', opening);
    id = String(opened.json['context_id'] ?? '');
    return opened;
  };

  /** Whether the context runs an operation: reading state of an origin no page is on says so. */
  const busy = async () => {
    const answer = await call('POST', `/v1/contexts/${id}/state/export`, {
      origin: 'https://context-probe.invalid',
    });
    if (answer.status === 200) return false;
    if (answer.status === 409 && answer.json['code'] === 'context_busy') return true;
    throw new Error(`state/export answered ${String(answer.status)} ${JSON.stringify(answer.json)}`);
  };
  const freed = async (part: string, seconds: number) => {
    const began = Date.now();
    const ok = await until(seconds * 1000, async () => !(await busy()), 250);
    check(
      `${part}: the context is free again`,
      ok,
      `within ${String(seconds)} s`,
      `${ok ? 'free' : 'still busy'} after ${String(Date.now() - began)} ms`,
    );
    return ok;
  };
  const permit = async (value: unknown) => {
    const answer = await call('POST', `/v1/contexts/${id}/flow/permit`, { permit: value });
    return { status: answer.status, taken: answer.json['taken'], code: answer.json['code'] };
  };
  const permitIs = async (part: string, when: string, value: unknown, taken: boolean) => {
    const answer = await permit(value);
    check(
      `${part}: the permit ${when}`,
      answer.status === 200 && answer.taken === taken,
      `200 {taken:${String(taken)}}`,
      answer,
    );
  };
  /** Waits for the line that asks, and gives its permit. */
  const asked = async (part: string, run: Run) => {
    await until(90_000, () => run.ended || run.lines.some((line) => line['type'] === 'acts'));
    const line = run.lines.find((one) => one['type'] === 'acts');
    if (line === undefined) notMet(`${part}: the flow never asked to act: ${JSON.stringify(short(run))}`);
    return line?.['permit'];
  };

  const after = (mark: number) => seen.slice(mark).map((url) => url.slice(0, 60)).slice(0, 12);

  /** The context takes the next flow, one that only reads. */
  const usable = async (part: string) => {
    if (await busy()) {
      note(`${part}: the context stays busy; the next part gets one of its own`);
      await open();
      return;
    }
    const again = await call('POST', '/v1/contexts', opening);
    const run = flow(id, [goto(`/${part}/after`)]);
    await until(90_000, () => run.ended);
    const final = run.lines.find((line) => line['type'] === 'final');
    check(
      `${part}: the context opens again and runs the next flow`,
      again.status === 201 && again.json['context_id'] === id && final?.['ok'] === true && count(`/${part}/after`) === 1,
      '201 with the same id, a final line with ok, the page asked once',
      { open: again.status, reused: again.json['reused'], lines: short(run), asked: count(`/${part}/after`) },
    );
  };

  const part = async (name: string, run: () => Promise<void>) => {
    say(`==> ${engineName}: ${name}`);
    const before = failed.length;
    const logMark = serverLog.length;
    try {
      await run();
      await usable(name);
    } catch (error) {
      check(`${name}: the part ran to its end`, false, 'no error', String(error));
    }
    if (failed.length > before) {
      for (const line of serverLog.slice(logMark).slice(-25)) say(`     log: ${line.slice(0, 500)}`);
    }
  };

  // --- the parts ----------------------------------------------------------------

  try {
    const opened = await open();
    check('the context opens', generated.status === 200 && opened.status === 201, '200 and 201', {
      generate: generated.status,
      open: opened.status,
      code: opened.json['code'],
    });
    if (failed.length > 0) return;

    // The ordinary case: every kind of step, nothing cut.
    let works = false;
    await part('plain', async () => {
      const run = flow(id, [
        goto('/plain/form'),
        { action: 'type', selector: '#i', text: 'hello there', timeout_ms: 60_000 },
        { action: 'click', selector: '#b', timeout_ms: 30_000 },
        { action: 'wait_for', selector: '#b', timeout_ms: 30_000 },
        goto('/plain/print'),
        { action: 'pdf', options: {}, timeout_ms: 60_000 },
        goto('/plain/next'),
      ]);
      const value = await asked('plain', run);
      if (value === undefined) return;
      await permitIs('plain', 'lets the flow act', value, true);
      await permitIs('plain', 'sent again, is answered the same', value, true);
      await until(150_000, () => run.ended);
      await sleep(1000);
      const got = {
        final: run.lines.find((line) => line['type'] === 'final')?.['ok'],
        text: typed('plain').includes('hello there'),
        clicks: count('/plain/click'),
        printing: count('/plain/printing'),
        next: count('/plain/next'),
      };
      works = got.text && got.clicks === 1 && got.next === 1;
      check(
        'plain: goto, type, click, wait_for, pdf and the step after all work uncut',
        got.final === true && works && got.printing >= 1,
        'final ok, the text, one click, a print, the next page once',
        { ...got, lines: short(run) },
      );
      note(`the pdf step took ${String(stepLine(run, 5)?.['duration_ms'])} ms (the page's beforeprint takes 4000)`);
    });
    if (!works) {
      note('the ordinary case does not work: no cut is tried on this engine');
      return;
    }

    await part('goto', async () => {
      const run = flow(id, [goto('/goto/slow'), goto('/goto/next')]);
      if (!(await until(60_000, () => run.ended || count('/goto/slow') >= 1)) || run.ended || run.lines.length > 0) {
        notMet(`goto: the page was not on its way: ${JSON.stringify(short(run))}`);
        run.cut();
        return;
      }
      run.cut();
      const mark = seen.length;
      note(`goto: cut while the page was on its way; busy right after: ${String(await busy())}`);
      await freed('goto', 45);
      await sleep(3000);
      check('goto: the next goto is never begun', count('/goto/next') === 0, '0 requests', count('/goto/next'));
      check('goto: the slow page was asked once', count('/goto/slow') === 1, '1 request', count('/goto/slow'));
      note(`goto: the site after the cut: ${JSON.stringify(after(mark))}`);
    });

    await part('type', async () => {
      const run = flow(id, [
        goto('/type/form'),
        { action: 'type', selector: '#i', text: TEXT, timeout_ms: 90_000 },
        { action: 'click', selector: '#b', timeout_ms: 30_000 },
        goto('/type/next'),
      ]);
      const value = await asked('type', run);
      if (value === undefined) return;
      check('type: no key went down before the permit', typed('type').length === 0, '0 inputs', typed('type').length);
      await permitIs('type', 'lets the flow act', value, true);
      const longest = () => Math.max(0, ...typed('type').map((one) => one.length));
      await until(60_000, () => run.ended || longest() >= 5);
      if (run.ended || longest() < 5 || longest() >= TEXT.length || stepLine(run, 1) !== undefined) {
        notMet(`type: not cut while keys went in: ${String(longest())} characters, ${JSON.stringify(short(run))}`);
        run.cut();
        return;
      }
      run.cut();
      const atCut = longest();
      note(`type: cut at ${String(atCut)} of ${String(TEXT.length)} characters; busy right after: ${String(await busy())}`);
      await freed('type', 100);
      await sleep(1000);
      const inputs = typed('type').length;
      await sleep(4000);
      check('type: no input once the context is free', typed('type').length === inputs, `${String(inputs)} inputs`, typed('type').length);
      check(
        'type: the step under way is finished (spec 16.6), the field got the whole text',
        typed('type').includes(TEXT),
        TEXT,
        typed('type').sort((a, b) => b.length - a.length)[0],
      );
      check('type: the click after it is never made', count('/type/click') === 0, '0 clicks', count('/type/click'));
      check('type: the goto after it is never begun', count('/type/next') === 0, '0 requests', count('/type/next'));
      await permitIs('type', 'asked again once the flow is over, is answered as before', value, true);
    });

    // `click` waits for its element, `wait_for` waits for its selector: the
    // element comes after the cut. No acting step was let act in either.
    for (const [name, step] of [
      ['click', { action: 'click', selector: '#late', timeout_ms: 40_000 }],
      ['wait', { action: 'wait_for', selector: '#late', timeout_ms: 40_000 }],
    ] as const) {
      await part(name, async () => {
        const run = flow(id, [goto(`/${name}/late`), step, goto(`/${name}/next`)]);
        await until(60_000, () => run.ended || stepLine(run, 0) !== undefined);
        if (run.ended || stepLine(run, 1) !== undefined || count(`/${name}/appeared`) > 0) {
          notMet(`${name}: not cut while the step waited: ${JSON.stringify(short(run))}`);
          run.cut();
          return;
        }
        run.cut();
        note(`${name}: cut while the step waited for its element; busy right after: ${String(await busy())}`);
        const came = await until(30_000, () => count(`/${name}/appeared`) >= 1);
        if (!came) note(`${name}: the page never said that the element came`);
        await freed(name, 60);
        await sleep(3000);
        if (name === 'click') check('click: no click without a permit', count('/click/click') === 0, '0 clicks', count('/click/click'));
        check(`${name}: the goto after it is never begun`, count(`/${name}/next`) === 0, '0 requests', count(`/${name}/next`));
      });
    }

    await part('pdf', async () => {
      const run = flow(id, [goto('/pdf/print'), { action: 'pdf', options: {}, timeout_ms: 60_000 }, goto('/pdf/next')]);
      await until(60_000, () => run.ended || count('/pdf/printing') >= 1, 10);
      if (run.ended || count('/pdf/printing') === 0 || stepLine(run, 1) !== undefined) {
        notMet(`pdf: not cut while it printed: ${JSON.stringify(short(run))}`);
        run.cut();
        return;
      }
      run.cut();
      const mark = seen.length;
      note(`pdf: cut while it printed; busy right after: ${String(await busy())}`);
      await freed('pdf', 60);
      await sleep(3000);
      check('pdf: the goto after it is never begun', count('/pdf/next') === 0, '0 requests', count('/pdf/next'));
      note(`pdf: the site after the cut: ${JSON.stringify(after(mark))}`);
    });

    /** A flow that waits to click, then a goto. */
    const clicking = (name: string) =>
      flow(id, [goto(`/${name}/form`), { action: 'click', selector: '#b', timeout_ms: 30_000 }, goto(`/${name}/next`)]);
    const nothingDone = async (name: string) => {
      await sleep(3000);
      check(`${name}: no click without a permit`, count(`/${name}/click`) === 0, '0 clicks', count(`/${name}/click`));
      check(`${name}: the goto after it is never begun`, count(`/${name}/next`) === 0, '0 requests', count(`/${name}/next`));
    };

    await part('nopermit', async () => {
      const run = clicking('nopermit');
      const value = await asked('nopermit', run);
      if (value === undefined) return;
      if (run.ended || stepLine(run, 1) !== undefined) {
        notMet('nopermit: the flow did not wait for its permit');
        return;
      }
      check('nopermit: nothing was clicked while it asked', count('/nopermit/click') === 0, '0 clicks', count('/nopermit/click'));
      run.cut();
      await freed('nopermit', 20);
      await permitIs('nopermit', 'that comes late changes nothing', value, false);
      await permitIs('nopermit', 'sent again, is answered the same', value, false);
      const other = await permit(randomUUID());
      check('nopermit: a permit nobody asked with', other.status === 404 && other.code === 'permit_unknown', '404 permit_unknown', other);
      await nothingDone('nopermit');
    });

    // The permit sent at once after the cut: taken or not, the answer and the page agree.
    await part('race', async () => {
      const run = clicking('race');
      const value = await asked('race', run);
      if (value === undefined) return;
      run.cut();
      const first = await permit(value);
      note(`race: a permit sent at once after the cut: ${JSON.stringify(first)}`);
      check('race: the permit is answered', first.status === 200 && typeof first.taken === 'boolean', '200 {taken}', first);
      await freed('race', 45);
      await permitIs('race', 'sent again, is answered the same', value, first.taken === true);
      await sleep(3000);
      const clicks = count('/race/click');
      check(
        'race: taken:false means no click, taken:true one at most',
        first.taken === true ? clicks <= 1 : clicks === 0,
        first.taken === true ? '0 or 1' : '0',
        clicks,
      );
      check('race: the goto after it is never begun', count('/race/next') === 0, '0 requests', count('/race/next'));
    });

    // The permit's own call is cut before its answer; the flow's caller stays.
    await part('lost', async () => {
      const run = clicking('lost');
      const value = await asked('lost', run);
      if (value === undefined) return;
      let answered = false;
      await new Promise<void>((resolve) => {
        const request = http.request(
          { host: '127.0.0.1', port, method: 'POST', path: `/v1/contexts/${id}/flow/permit`, headers, agent: false },
          () => {
            answered = true;
          },
        );
        request.on('error', () => undefined);
        request.on('close', resolve);
        request.end(JSON.stringify({ permit: value }), () => request.destroy());
      });
      if (answered) {
        notMet('lost: the permit was answered before the call was cut');
      }
      await until(90_000, () => run.ended);
      await sleep(1000);
      const again = await permit(value);
      const clicks = count('/lost/click');
      const clicked = stepLine(run, 1)?.['ok'];
      check(
        'lost: asked again, the answer, the step and the page agree',
        again.status === 200 && again.taken === clicked && clicks === (again.taken === true ? 1 : 0),
        '200; taken as the click step is ok, and one click exactly when taken',
        { again, clicks, lines: short(run) },
      );
    });

    await part('permitted', async () => {
      const run = clicking('permitted');
      const value = await asked('permitted', run);
      if (value === undefined) return;
      await permitIs('permitted', 'lets the flow act', value, true);
      if (run.ended || stepLine(run, 1) !== undefined) {
        notMet('permitted: the click step was over before the cut');
        run.cut();
        return;
      }
      run.cut();
      await freed('permitted', 45);
      await sleep(3000);
      check('permitted: the click under way is made, once', count('/permitted/click') === 1, '1 click', count('/permitted/click'));
      check('permitted: the goto after it is never begun', count('/permitted/next') === 0, '0 requests', count('/permitted/next'));
      await permitIs('permitted', 'asked again once the flow is over, is answered as before', value, true);
    });

    say(`==> ${engineName}: the end`);
    const health = await call('GET', '/v1/health');
    check('the sidecar is well after the cuts', health.status === 200, '200', {
      status: health.status,
      contexts_in_use: health.json['contexts_in_use'],
    });
    const closed = await call('DELETE', `/v1/contexts/${id}`);
    check('the context closes', closed.status === 204, '204', { status: closed.status, code: closed.json['code'] });
    const gone = await permit(randomUUID());
    check('a permit for a closed context', gone.status === 404 && gone.code === 'context_not_found', '404 context_not_found', gone);
    const broke = serverLog.filter((line) =>
      /a flow broke after its stream began|operation failed; closing the context|did not end/.test(line),
    );
    check('no cut is logged as a broken flow or a lost context', broke.length === 0, 'no such line', broke.slice(0, 5).map((line) => line.slice(0, 600)));
  } finally {
    await app.server.close();
    say(`${engineName}: ${String(held)} held, ${String(failed.length)} failed, ${String(unmet.length)} not met`);
    expect.soft(failed, 'checks that did not hold').toEqual([]);
    expect.soft(unmet, 'NOT MET: moments that never came').toEqual([]);
  }
}

describe('a call to a sidecar cut in every kind of step', () => {
  it('chromium', async () => scenario('chromium'), 900_000);
  it('firefox', async () => scenario('firefox'), 900_000);
});
