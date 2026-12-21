/**
 * A page whose renderer crashes, in real Chrome (F146): its own request
 * ends, typed and soon, and the sidecar and every other persona go on.
 *
 * Where that fails, the driver keeps this process's only thread for good,
 * and no time limit of a test fires. A thread of its own ends the process
 * then, so a failure is a file whose worker ended, not a run that hangs.
 *
 * The test ends the renderer itself, at a moment it knows: what makes a
 * renderer crash of itself, and how soon the browser hears of it, differ
 * by host. It finds the processes without a command of its own, so
 * nothing but the driver can keep its thread.
 */
import { mkdtemp, readdir, readFile, readlink, rm } from 'node:fs/promises';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { Worker } from 'node:worker_threads';

import type { CaptureOptions, PageResult, Wait } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import { startTestProxy, type TestProxy } from '@kage/engine-core/testing';
import { chromium, type Browser, type Page } from 'patchright';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';

import { endCrashedFrames, endWithCrash } from './driver-crash.js';
import { ChromiumEngine, detectHost } from './index.js';

vi.setConfig({ testTimeout: 60_000, hookTimeout: 120_000 });

/** How long this thread may stop answering. */
const STALL_MS = 15_000;
/** How often the watcher looks. */
const LOOK_MS = 250;

const page = (script: string, body = '') =>
  `<!doctype html><title>Page</title><body><p>text</p><script>${script}</script>${body}`;
const PAGES: Readonly<Record<string, string>> = {
  '/plain': page(''),
  // Its renderer ends while the page loads.
  '/loading': page('', '<img src="/crash">'),
  // Once the page loaded, its renderer waits for an answer that never comes,
  // so that what is asked of the page then waits too; and it ends.
  '/loaded': page(
    `addEventListener('load', () => setTimeout(() => { const asked = new XMLHttpRequest(); asked.open('GET', '/crash', false); asked.send(); }));`,
  ),
};
/** How long after a page asked for `/crash` its renderer ends. */
const CRASH_AFTER_MS = 1_000;
/** How long a request waits after its page loaded, before it reads the page. */
const READ_AFTER_MS = 500;
/** How long the test waits for what it reads of the processes. */
const PROCESSES_MS = 5_000;

const NO_CAPTURE: CaptureOptions = {
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
};

let root: string;
let chrome: string;
let site: http.Server;
let proxy: TestProxy;
let engine: ChromiumEngine;
let watcher: Worker;
let beats: NodeJS.Timeout;
let persona: EngineContext;
let other: EngineContext;
/** Ends the renderers of the browser whose page asks for `/crash`; how many. */
let crash: () => Promise<number>;
/** How many renderers the page that asked for it last ended. */
let crashing: Promise<number> = Promise.resolve(0);

const open = async (name: string): Promise<EngineContext> => {
  const { fingerprint } = await engine.generatePersona({
    seed: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
    claimed_os: 'linux',
    languages: ['en-US'],
    screen: { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 },
  });
  return engine.openContext({
    persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
    fingerprint,
    proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
    locale: 'en-US',
    languages: ['en-US'],
    timezone: 'Europe/Berlin',
    geolocation: null,
    screen: (fingerprint as FingerprintDocument).native.screen,
    profile_dir: `personas/${name}`,
  });
};

const env = () => ({
  artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
  defaultArtifactPrefix: 'sidecar/test',
});

/** What `context` reads of `pathname`, once it waited for `wait`. */
const go = (
  context: EngineContext,
  pathname: string,
  wait: Wait = { until: 'load' },
): Promise<PageResult> =>
  context.navigate(
    {
      url: `http://site.kage.test${pathname}`,
      wait,
      timeout_ms: 30_000,
      capture: { ...NO_CAPTURE, dom: true },
    },
    env(),
  );

/** The profile of the persona `name`. */
const profileOf = (name: string): string =>
  path.join(root, 'personas', 'personas', name, 'user-data');

/** What `work` comes to, or a failure where it takes longer than {@link PROCESSES_MS}. */
async function bounded<T>(work: Promise<T>, what: string): Promise<T> {
  let bound: NodeJS.Timeout | undefined;
  try {
    return await Promise.race([
      work,
      new Promise<never>((_resolve, reject) => {
        bound = setTimeout(() => {
          reject(new Error(`${what} took more than ${String(PROCESSES_MS)} ms`));
        }, PROCESSES_MS);
      }),
    ]);
  } finally {
    clearTimeout(bound);
  }
}

/** The browser that holds the profile `userData`: the process its lock names. */
async function browserIn(userData: string): Promise<number> {
  const lock = await bounded(readlink(path.join(userData, 'SingletonLock')), 'the profile’s lock');
  return Number(lock.slice(lock.lastIndexOf('-') + 1));
}

/** The processes under `pid`, as the kernel lists each one's children. */
async function under(pid: number): Promise<number[]> {
  const found: number[] = [];
  for (const task of await readdir(`/proc/${String(pid)}/task`).catch(() => [])) {
    const children = await readFile(`/proc/${String(pid)}/task/${task}/children`, 'utf8').catch(
      () => '',
    );
    for (const child of children.split(' ').filter(Boolean).map(Number)) {
      found.push(child, ...(await under(child)));
    }
  }
  return found;
}

/** Ends a process at once, where it is still there. */
function kill(pid: number): void {
  try {
    process.kill(pid, 'SIGKILL');
  } catch {
    // It ended already.
  }
}

/** Ends the renderers of the persona `name` at once, as a crash ends them; how many. */
async function crashRenderers(name: string): Promise<number> {
  const renderers: number[] = [];
  const pids = await bounded(
    browserIn(profileOf(name)).then((browser) => under(browser)),
    'the browser’s processes',
  );
  for (const pid of pids) {
    const args = await bounded(
      readFile(`/proc/${String(pid)}/cmdline`, 'utf8').catch(() => ''),
      'a process’s arguments',
    );
    if (args.includes('--type=renderer')) {
      renderers.push(pid);
    }
  }
  renderers.forEach(kill);
  return renderers.length;
}

/** Ends the browser that holds the profile `userData` at once. */
async function killBrowser(userData: string): Promise<void> {
  kill(await browserIn(userData));
}

/** What `work` comes to, or `still waiting` after `ms`. */
async function within(work: Promise<string>, ms: number): Promise<string> {
  let bound: NodeJS.Timeout | undefined;
  const outcome = await Promise.race([
    work,
    new Promise<string>((resolve) => {
      bound = setTimeout(() => {
        resolve('still waiting');
      }, ms);
    }),
  ]);
  clearTimeout(bound);
  return outcome;
}

/** Neither browser was lost: both personas read their next page. */
async function expectBothGoOn(): Promise<void> {
  for (const context of [persona, other]) {
    expect(await go(context, '/plain')).toMatchObject({ error: null, status: 200, title: 'Page' });
    expect(context.worn).toBeNull();
  }
}

/**
 * Ends this process where its thread stops answering, with what it started:
 * it counts only the time of its own looks, so a process that is stopped
 * from outside, or a host that sleeps, is not taken for it.
 */
function watch(beat: Int32Array, folder: string): Worker {
  return new Worker(
    `const { workerData: [beat, folder] } = process.getBuiltinModule('node:worker_threads');
     const { readdirSync, readFileSync, rmSync, writeSync } = process.getBuiltinModule('node:fs');
     const read = (read, ...args) => { try { return read(...args); } catch { return []; } };
     const under = (pid) => read(readdirSync, '/proc/' + pid + '/task')
       .flatMap((task) => String(read(readFileSync, '/proc/' + pid + '/task/' + task + '/children', 'utf8')).split(' ').filter(Boolean).map(Number))
       .flatMap((child) => [child, ...under(child)]);
     let seen = Atomics.load(beat, 0), stalled = 0, looked = Date.now();
     setInterval(() => {
       const now = Date.now(), at = Atomics.load(beat, 0);
       stalled = at === seen ? stalled + Math.max(0, Math.min(now - looked, ${String(2 * LOOK_MS)})) : 0;
       seen = at;
       looked = now;
       if (stalled <= ${String(STALL_MS)}) return;
       writeSync(2, 'the driver stopped the process: a crashed page ended more than its own request\\n');
       // Its browsers and displays, and their files, go with it.
       for (const pid of under(process.pid)) try { process.kill(pid, 'SIGKILL'); } catch {}
       rmSync(folder, { recursive: true, force: true });
       process.kill(process.pid, 'SIGKILL');
     }, ${String(LOOK_MS)});`,
    { eval: true, workerData: [beat, folder] },
  );
}

beforeAll(async () => {
  root = await mkdtemp(path.join(tmpdir(), 'kage-crash-'));
  const beat = new Int32Array(new SharedArrayBuffer(Int32Array.BYTES_PER_ELEMENT));
  beats = setInterval(() => {
    Atomics.add(beat, 0, 1);
  }, LOOK_MS);
  watcher = watch(beat, root);
  watcher.unref();

  const host = await detectHost();
  chrome = host.chromePath;
  crash = () => crashRenderers('crashes');
  site = http.createServer((request, response) => {
    if (request.url === '/crash') {
      // Never answered: the renderer that asked ends first.
      crashing = new Promise((resolve) => {
        setTimeout(() => {
          resolve(crash());
        }, CRASH_AFTER_MS);
      });
      return;
    }
    response.setHeader('content-type', 'text/html');
    response.end(PAGES[request.url ?? ''] ?? '');
  });
  await new Promise<void>((resolve) => site.listen(0, '127.0.0.1', resolve));
  proxy = await startTestProxy({ httpPort: (site.address() as AddressInfo).port });
  engine = new ChromiumEngine(
    {
      personasDir: path.join(root, 'personas'),
      gl: 'llvmpipe',
      selftestPages: [],
      log: silentLog,
      allowCrossOsClaims: false,
    },
    host,
  );
  [persona, other] = await Promise.all([open('crashes'), open('goes-on')]);
});

afterAll(async () => {
  await engine.close();
  await proxy.stop();
  site.closeAllConnections();
  site.close();
  clearInterval(beats);
  await watcher.terminate();
  await rm(root, { recursive: true, force: true });
});

describe('a page whose renderer crashes ends its own request only (F146)', () => {
  it.each([
    ['as it loads', '/loading', { until: 'load' }],
    ['once it loaded', '/loaded', { until: 'load', extra_ms: READ_AFTER_MS }],
    ['as it waits for an element', '/loaded', { until: 'load', selector: '#later' }],
  ] satisfies [string, string, Wait][])('%s', async (_when, pathname, wait) => {
    crashing = Promise.resolve(0);
    const began = Date.now();
    const [crashed, meanwhile] = await Promise.all([
      go(persona, pathname, wait),
      go(other, '/plain'),
    ]);
    expect(await crashing).toBeGreaterThan(0);
    // The crash ends it, not a time limit.
    expect(Date.now() - began).toBeLessThan(15_000);
    expect(crashed).toMatchObject({
      error: { code: 'navigation_failed', message: expect.stringContaining('crashed') as string },
      dom_html: null,
    });
    expect(meanwhile).toMatchObject({ error: null, status: 200, title: 'Page' });
    await expectBothGoOn();
  });

  describe('and what the driver is asked of it after', () => {
    let browser: Browser;
    let crashed: Page;

    beforeAll(async () => {
      browser = await chromium.launch({ executablePath: chrome, headless: true });
      crashed = await browser.newPage();
      endCrashedFrames(crashed);
      const session = await browser.newBrowserCDPSession();
      crash = async () => {
        const { processInfo } = await session.send('SystemInfo.getProcessInfo');
        const renderers = processInfo.filter(({ type }) => type === 'renderer');
        renderers.forEach(({ id }) => {
          kill(id);
        });
        return renderers.length;
      };
      const { port } = site.address() as AddressInfo;
      const ended = crashed.waitForEvent('crash', { timeout: 15_000 });
      await crashed.goto(`http://127.0.0.1:${String(port)}/loaded`);
      // Asked as the page waits, and so asked still as it crashes.
      await new Promise((resolve) => setTimeout(resolve, READ_AFTER_MS));
      const asked = crashed.evaluate('1').catch(() => undefined);
      await ended;
      await asked;
      expect(await crashing).toBeGreaterThan(0);
    });

    afterAll(async () => {
      crash = () => crashRenderers('crashes');
      await browser.close();
    });

    it.each([
      ['a wait for an element, short', (tab: Page) => tab.waitForSelector('p', { timeout: 50 })],
      [
        'a wait for an element, shorter than its pause',
        (tab: Page) => tab.waitForSelector('p', { timeout: 99 }),
      ],
      ['a count of elements', (tab: Page) => tab.locator('p').count()],
      ['its document', (tab: Page) => tab.content()],
      ['a script', (tab: Page) => tab.evaluate('1')],
      ['its title', (tab: Page) => tab.title()],
      ['whether an element shows', (tab: Page) => tab.locator('p').isVisible()],
    ])('ends at once: %s', async (_what, ask) => {
      const began = Date.now();
      const ended = await ask(crashed).then(
        () => null,
        (error: unknown) => (error instanceof Error ? error.message : String(error)),
      );
      expect(Date.now() - began).toBeLessThan(1_000);
      // A failure is the driver's own, of a page that crashed.
      if (ended !== null) {
        expect(ended).toMatch(/crashed|closed/);
      }
    });
  });

  it('a browser that ended of itself is replaced', async () => {
    const ends = await open('ends');
    expect(await go(ends, '/plain')).toMatchObject({ error: null });
    await killBrowser(profileOf('ends'));
    await vi.waitFor(
      () => {
        expect(ends.worn).toBe('the browser ended');
      },
      { timeout: 10_000 },
    );
    await ends.close();
    expect(persona.worn).toBeNull();
  });

  it('the cookies it is given after it still go in', async () => {
    expect(
      (await go(persona, '/loaded', { until: 'load', extra_ms: READ_AFTER_MS })).error?.code,
    ).toBe('navigation_failed');
    const cookie = {
      domain: 'site.kage.test',
      host_only: true,
      path: '/',
      name: 'after',
      value: 'a1',
      secure: false,
      http_only: false,
      same_site: null,
      expires_at: null,
    };
    expect(
      await persona.importState({ origin: 'http://site.kage.test', cookies: [cookie] }),
    ).toEqual({ imported: 1, rejected: [] });
    const { cookies } = await persona.exportState({ origin: 'http://site.kage.test' });
    expect(cookies.map(({ name, value }) => [name, value])).toContainEqual(['after', 'a1']);
    await expectBothGoOn();
  });

  it('a command of the engine’s own ends as the browser does', async () => {
    const browser = await chromium.launchPersistentContext(path.join(root, 'direct'), {
      executablePath: chrome,
      headless: true,
    });
    const tab = browser.pages()[0] ?? (await browser.newPage());
    endCrashedFrames(tab);
    const session = await browser.newCDPSession(tab);
    endWithCrash(session, tab);
    // Never answered while the browser lives.
    const settled = session
      .send('Runtime.evaluate', { expression: 'new Promise(() => {})', awaitPromise: true })
      .then(
        () => 'answered',
        (error: unknown) => (error instanceof Error ? error.message : String(error)),
      );
    await killBrowser(path.join(root, 'direct'));
    expect(await within(settled, 10_000)).toBe('Target closed');
    // Gone with its browser already.
    expect(browser.pages()).toEqual([]);
  });

  it('a browser that ends at any moment of a request ends that request', async () => {
    const ended: string[] = [];
    for (const after of [0, 10, 20, 30, 40, 60, 80]) {
      const ends = await open('ends');
      // The request after the first takes a fresh tab.
      expect(await go(ends, '/plain')).toMatchObject({ error: null });
      const ending = setTimeout(() => {
        void killBrowser(profileOf('ends'));
      }, after);
      const outcome = await within(
        go(ends, '/plain').then(
          (result) => result.error?.code ?? 'ok',
          () => 'threw',
        ),
        15_000,
      );
      clearTimeout(ending);
      ended.push(`${String(after)} ms: ${outcome}`);
      if (outcome !== 'still waiting') {
        await ends.close();
      }
    }
    expect(ended.filter((line) => line.endsWith('still waiting'))).toEqual([]);
  }, 300_000);
});
