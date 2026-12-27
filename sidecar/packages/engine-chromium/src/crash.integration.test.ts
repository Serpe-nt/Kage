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
import { mkdtemp, readdir, readFile, readlink } from 'node:fs/promises';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { isMainThread, Worker } from 'node:worker_threads';

import type { CaptureOptions, PageResult, Wait } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy, type TestProxy } from '@kage/engine-core/testing';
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
  // The test ends its renderer while the page loads.
  '/loading': page('', '<img src="/crash">'),
  // Once the page loaded, its renderer waits for an answer that never comes,
  // so that what is asked of the page then waits too; the test ends the
  // renderer then.
  '/loaded': page(
    `addEventListener('load', () => setTimeout(() => { const asked = new XMLHttpRequest(); asked.open('GET', '/crash', false); asked.send(); }));`,
  ),
};
/**
 * How long after a page asked for `/crash` the test ends its renderer: well
 * after the request began to read the page, so that the read waits on it.
 */
const CRASH_AFTER_MS = 3_000;
/** How soon a request ends once its renderer ended: well within the read limit. */
const ENDS_WITHIN_MS = 5_000;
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
/** How many renderers the test ended for the page that asked for `/crash` last. */
let crashing: Promise<number> = Promise.resolve(0);
/** When the test ended them. */
let crashedAt = 0;
/** The test's ends of renderers that are still to come. */
const crashes = new Set<NodeJS.Timeout>();

const open = async (name: string): Promise<EngineContext> => {
  const { fingerprint } = await engine.generatePersona({
    seed: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
    claimed_os: 'linux',
    languages: ['en-US'],
    generator: null,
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

/**
 * The processes under `pid`, as the kernel lists each one's children. The
 * list of `pid` itself must be there; one of a process that ended
 * meanwhile is empty.
 */
async function under(pid: number, top = true): Promise<number[]> {
  const found: number[] = [];
  const tasks = readdir(`/proc/${String(pid)}/task`);
  for (const task of top ? await tasks : await tasks.catch(() => [])) {
    const list = readFile(`/proc/${String(pid)}/task/${task}/children`, 'utf8');
    const children = top ? await list : await list.catch(() => '');
    for (const child of children.split(' ').filter(Boolean).map(Number)) {
      found.push(child, ...(await under(child, false)));
    }
  }
  return found;
}

/** Ends a process at once, where it is still there; never this one or a group. */
function kill(pid: number): void {
  if (!Number.isInteger(pid) || pid <= 1 || pid === process.pid) {
    throw new Error(`not a process to end: ${String(pid)}`);
  }
  try {
    process.kill(pid, 'SIGKILL');
  } catch (error) {
    // It ended already.
    if ((error as NodeJS.ErrnoException).code !== 'ESRCH') {
      throw error;
    }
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
  if (renderers.length === 0) {
    throw new Error(`the browser of ${name} has no renderer to end`);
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
  // In a thread of a pool, this process would be the pool's, and its own.
  if (!isMainThread) {
    throw new Error('the watcher ends its process: the test must run in a process of its own');
  }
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
       try {
         try { writeSync(2, 'the driver stopped the process: a crashed page ended more than its own request\\n'); } catch {}
         // Its browsers and displays, and their files, go with it.
         for (const pid of under(process.pid)) try { process.kill(pid, 'SIGKILL'); } catch {}
         rmSync(folder, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
       } finally {
         process.kill(process.pid, 'SIGKILL');
       }
     }, ${String(LOOK_MS)});`,
    { eval: true, workerData: [beat, folder] },
  );
}

beforeAll(async () => {
  // The test and its watcher find processes by these lists alone.
  await readFile(`/proc/${String(process.pid)}/task/${String(process.pid)}/children`).catch(
    (error: unknown) => {
      throw new Error('the kernel lists no process’s children here (CONFIG_PROC_CHILDREN)', {
        cause: error,
      });
    },
  );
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
      const crashed = new Promise<number>((resolve) => {
        const timer = setTimeout(() => {
          crashes.delete(timer);
          resolve(
            crash().then((renderers) => {
              crashedAt = Date.now();
              return renderers;
            }),
          );
        }, CRASH_AFTER_MS);
        crashes.add(timer);
      });
      // Its failure is the test's that awaits it.
      crashed.catch(() => undefined);
      crashing = crashed;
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
    },
    host,
  );
  [persona, other] = await Promise.all([open('crashes'), open('goes-on')]);
});

/** Runs every step, though one fails; then fails as the first did. */
async function everyStep(...steps: (() => unknown)[]): Promise<void> {
  const failed: unknown[] = [];
  for (const step of steps) {
    try {
      await step();
    } catch (error) {
      failed.push(error);
    }
  }
  if (failed.length > 0) {
    throw failed[0];
  }
}

afterAll(async () => {
  await everyStep(
    () => (engine as ChromiumEngine | undefined)?.close(),
    () => (proxy as TestProxy | undefined)?.stop(),
    () => {
      const server = site as http.Server | undefined;
      server?.closeAllConnections();
      server?.close();
    },
    () => {
      clearInterval(beats);
      crashes.forEach(clearTimeout);
    },
    () => (watcher as Worker | undefined)?.terminate(),
    () => removeTempFolder(root),
  );
});

describe('a page whose renderer crashes ends its own request only (F146)', () => {
  it.each([
    ['as it loads', '/loading', { until: 'load' }],
    ['once it loaded', '/loaded', { until: 'load', extra_ms: READ_AFTER_MS }],
    ['as it waits for an element', '/loaded', { until: 'load', selector: '#later' }],
  ] satisfies [string, string, Wait][])('%s', async (_when, pathname, wait) => {
    crashing = Promise.resolve(0);
    let endedAt = 0;
    const [crashed, meanwhile] = await Promise.all([
      go(persona, pathname, wait).then((result) => {
        endedAt = Date.now();
        return result;
      }),
      go(other, '/plain'),
    ]);
    expect(await crashing).toBeGreaterThan(0);
    // The crash ends it, not a time limit.
    expect(endedAt - crashedAt).toBeLessThan(ENDS_WITHIN_MS);
    expect(crashed).toMatchObject({
      error: { code: 'navigation_failed', message: expect.stringContaining('crashed') as string },
      dom_html: null,
    });
    expect(meanwhile).toMatchObject({ error: null, status: 200, title: 'Page' });
    await expectBothGoOn();
  });

  describe('and what the driver is asked of it after', () => {
    let browser: Browser | undefined;
    let crashed: Page;

    beforeAll(async () => {
      browser = await chromium.launch({ executablePath: chrome, headless: true });
      crashed = await browser.newPage();
      endCrashedFrames(crashed);
      const session = await browser.newBrowserCDPSession();
      crash = async () => {
        const { processInfo } = await session.send('SystemInfo.getProcessInfo');
        const renderers = processInfo.filter(({ type }) => type === 'renderer');
        if (renderers.length === 0) {
          throw new Error('the browser has no renderer to end');
        }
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
      await browser?.close();
    });

    // What the driver answers of a page that crashed; `null` where it fails:
    // a title it answers empty, with no document to read it from.
    it.each([
      [
        'a wait for an element, short',
        (tab: Page) => tab.waitForSelector('p', { timeout: 50 }),
        null,
      ],
      [
        'a wait for an element, shorter than its pause',
        (tab: Page) => tab.waitForSelector('p', { timeout: 99 }),
        null,
      ],
      ['a count of elements', (tab: Page) => tab.locator('p').count(), null],
      ['its document', (tab: Page) => tab.content(), null],
      ['a script', (tab: Page) => tab.evaluate('1'), null],
      ['its title', (tab: Page) => tab.title(), ''],
      ['whether an element shows', (tab: Page) => tab.locator('p').isVisible(), null],
    ] satisfies [string, (tab: Page) => Promise<unknown>, string | null][])(
      'ends at once: %s',
      async (_what, ask, answer) => {
        const began = Date.now();
        const ended = await ask(crashed).then(
          (value: unknown) => ({ value }),
          (error: unknown) => ({ error: error instanceof Error ? error.message : String(error) }),
        );
        expect(Date.now() - began).toBeLessThan(1_000);
        // A failure is the driver's own, of a page that crashed.
        expect(ended).toEqual(
          answer === null
            ? { error: expect.stringMatching(/crashed|closed/) as string }
            : { value: answer },
        );
      },
    );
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
    crashing = Promise.resolve(0);
    expect(await go(persona, '/loaded', { until: 'load', extra_ms: READ_AFTER_MS })).toMatchObject({
      error: { code: 'navigation_failed', message: expect.stringContaining('crashed') as string },
    });
    expect(await crashing).toBeGreaterThan(0);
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
    try {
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
      // Headless Chrome takes the profile's lock as a headed one does.
      await killBrowser(path.join(root, 'direct'));
      expect(await within(settled, 10_000)).toBe('Target closed');
      // Gone with its browser already.
      expect(browser.pages()).toEqual([]);
    } finally {
      // A browser that ended closes as nothing.
      await browser.close().catch(() => undefined);
    }
  });

  it('a browser that stops answering as it starts fails its start, ends, and starts anew', async () => {
    const launch = chromium.launchPersistentContext.bind(chromium);
    let pid = 0;
    const stops = vi
      .spyOn(chromium, 'launchPersistentContext')
      .mockImplementationOnce(async (...of) => {
        const started = await launch(...of);
        pid = await browserIn(profileOf('stops'));
        process.kill(pid, 'SIGSTOP');
        return started;
      });
    const begun = Date.now();
    try {
      await expect(open('stops')).rejects.toMatchObject({
        code: 'browser_launch_failed',
        message: 'Chrome did not start: it had not opened its first tab after 20000 ms',
      });
      expect(Date.now() - begun).toBeLessThan(45_000);
      // It is gone, and its profile is free.
      expect(pid).toBeGreaterThan(1);
      expect(() => process.kill(pid, 0)).toThrow('ESRCH');
      pid = 0;
      const again = await open('stops');
      expect(await go(again, '/plain')).toMatchObject({ error: null });
      await again.close();
    } finally {
      stops.mockRestore();
      if (pid > 1) {
        kill(pid);
      }
    }
  }, 90_000);

  it('a browser that ends at any moment of a request ends that request', async () => {
    const ended: string[] = [];
    for (const after of [0, 10, 20, 30, 40, 60, 80]) {
      const ends = await open('ends');
      // The request after the first takes a fresh tab.
      expect(await go(ends, '/plain')).toMatchObject({ error: null });
      const ending = new Promise((resolve) => setTimeout(resolve, after)).then(() =>
        killBrowser(profileOf('ends')),
      );
      const outcome = await within(
        go(ends, '/plain').then(
          (result) => result.error?.code ?? 'ok',
          () => 'threw',
        ),
        15_000,
      );
      await ending;
      await vi.waitFor(
        () => {
          expect(ends.worn).not.toBeNull();
        },
        { timeout: 10_000 },
      );
      ended.push(`${String(after)} ms: ${outcome}, ${String(ends.worn)}`);
      if (outcome !== 'still waiting') {
        await ends.close();
      }
    }
    expect(ended.filter((line) => line.includes('still waiting'))).toEqual([]);
    // The browser ended under a request, not only after it.
    expect(ended.filter((line) => !line.includes(': ok,'))).not.toEqual([]);
    expect(ended.filter((line) => line.endsWith('the browser ended'))).not.toEqual([]);
  }, 300_000);
});
