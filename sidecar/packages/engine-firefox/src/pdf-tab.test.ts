import { EventEmitter } from 'node:events';
import { access, mkdtemp, readdir, rm, truncate, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { FlowRequest, NavigateRequest } from '@kage/contract';
import { KeptHeads, silentLog, type OperationEnv } from '@kage/engine-core';
import type { BrowserContext, Page } from 'playwright-core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { FirefoxContext, type FirefoxContextParts } from './context.js';
import type { PageProcess } from './page-processes.js';
import { makePrintDir, printDirName } from './print-dir.js';

/** A browser that only opens and closes tabs, each in a process of its own unless it says another. */
class FakeBrowser extends EventEmitter {
  tabs: object[] = [];
  /** Tabs of pages that the driver has not reported: their first document has not begun. */
  unreported: object[] = [];
  /** Whether those can be closed. */
  closes = true;
  /** Whether every page takes note of the scripts. */
  notes = true;
  /** The open tab. */
  open: () => unknown = () => undefined;
  opened = 0;
  /** The scripts that run in every new document. */
  scripts = 0;
  /** The processes fresh tabs go into before new ones are started. */
  shared: number[] = [];
  /** Whether the processes of closed tabs end. */
  ends = true;
  answers = true;
  running: number[] = [];

  tab(): Page {
    this.opened += 1;
    const pid = this.shared.shift() ?? this.opened;
    this.running = [...new Set([...this.running, pid])];
    const page = Object.assign(new EventEmitter(), {
      pid,
      frames: () => [page],
      parentFrame: () => null,
      evaluate: () =>
        this.answers
          ? Promise.resolve({ id: 'top', deaf: false, list: [] })
          : new Promise(() => undefined),
      close: () => {
        this.tabs = this.tabs.filter((tab) => tab !== page);
        if (this.ends && !this.tabs.some((tab) => (tab as { pid: number }).pid === pid)) {
          this.running = this.running.filter((other) => other !== pid);
        }
        return Promise.resolve();
      },
    });
    this.tabs.push(page);
    return page as unknown as Page;
  }
  newPage = () => {
    const page = this.tab();
    this.emit('page', page);
    return Promise.resolve(page);
  };
  pages = () => [...this.tabs];
  others = () =>
    [
      ...this.tabs.filter((tab) => tab !== this.open()).map((tab) => tab as Page),
      ...this.unreported.map((tab) => ({
        close: () => {
          this.unreported = this.closes
            ? this.unreported.filter((other) => other !== tab)
            : this.unreported;
          return Promise.resolve();
        },
      })),
    ].map((tab) => ({ own: this.led, close: () => tab.close() }));
  /** Whether the open tab led to every other. */
  led = false;
  addInitScript = () => {
    this.scripts += 1;
    if (!this.notes) {
      return new Promise(() => undefined);
    }
    return Promise.resolve({
      dispose: () => {
        this.scripts -= 1;
        // A page stuck in a script never takes note.
        return new Promise(() => undefined);
      },
    });
  };
  close = () => Promise.resolve();

  now = (): PageProcess[] =>
    this.running.map((pid) => ({ pid, started: '1', name: 'Web Content' }));
  since = (before: readonly PageProcess[]) =>
    this.now().filter(({ pid }) => !before.some((other) => other.pid === pid));
  outlive = (before: readonly PageProcess[]) =>
    // A process is ended only once no tab could bring another.
    Promise.resolve(
      this.others().length === 0 && this.running.length === 1 && this.since(before).length === 1,
    );
}

const env = {} as OperationEnv;
const asks = (pdf: boolean, tab?: string) =>
  ({ capture: { pdf: pdf ? {} : null }, tab }) as unknown as NavigateRequest;
const flowOf = (pdf: boolean, actions: object[]) =>
  ({ capture: { pdf: pdf ? {} : null }, actions }) as unknown as FlowRequest;

describe('the tabs of a Firefox browser and the PDFs of its requests (F262)', () => {
  let root = '';
  let dir = '';
  let browser: FakeBrowser;
  let context: FirefoxContext;
  let released: string[][];

  /** What the session does in an operation: a fresh tab or the kept one, then the capture. */
  const session = (fresh: boolean) => async () => {
    if (fresh) {
      await context.freshPage();
    }
  };
  const run = async (fresh: boolean, pdf: boolean, tab?: string): Promise<void> => {
    Object.assign(context, { pageSession: { navigate: session(fresh), close: () => undefined } });
    await context.navigate(asks(pdf, tab), env);
  };
  const printed = async () => {
    // Outside of any request: a tab that may print says so first.
    const why = await context.pdf().then(
      () => '',
      (error: unknown) => (error as Error).message,
    );
    return !/not certain|may still print/.test(why);
  };

  beforeEach(async () => {
    root = await mkdtemp(path.join(tmpdir(), 'kage-pdf-tab-'));
    dir = printDirName(root);
    await makePrintDir(dir);
    browser = new FakeBrowser();
    released = [];
    context = new FirefoxContext({
      context: browser as unknown as BrowserContext,
      page: browser.tab(),
      printDir: dir,
      processes: browser,
      otherTabs: browser.others,
      keptHeads: KeptHeads.parse(null),
      keptHeadsPath: path.join(root, 'heads.json'),
      cacheEntries: path.join(root, 'entries'),
      browserVersion: '156.0.1',
      applied: {},
      personaSeed: '00'.repeat(32),
      display: ':0',
      selftestPages: [],
      log: silentLog,
      release: async () => {
        released.push(await readdir(root));
      },
    } as unknown as FirefoxContextParts);
    browser.open = () => context.page;
  });
  afterEach(async () => {
    await context.close();
    await rm(root, { recursive: true, force: true });
  });

  it('are listened to for a PDF only, and from the first page on', async () => {
    await run(false, false);
    await run(true, false);
    expect(browser.scripts).toBe(0);
    await run(true, true);
    expect(browser.scripts).toBe(1);
    expect(await printed()).toBe(true);
    await run(true, false);
    await run(true, false);
    expect(browser.scripts).toBe(0);
    expect(await printed()).toBe(false);
  });

  it('are listened to from the start where the first request asks for a PDF', async () => {
    await run(false, true);
    expect(browser).toMatchObject({ scripts: 1, opened: 1 });
    expect(await printed()).toBe(true);
  });

  it.each([
    ['its final capture', flowOf(true, [])],
    ['a pdf step', flowOf(false, [{ action: 'pdf', options: {} }])],
    ['an extract step', flowOf(false, [{ action: 'extract', capture: { pdf: {} } }])],
  ])('are listened to for a flow that prints in %s', async (_what, request) => {
    await run(false, false);
    Object.assign(context, { pageSession: { flow: session(true), close: () => undefined } });
    await context.flow(request, env, () => undefined);
    expect(await printed()).toBe(true);
  });

  it('are closed for a PDF, those a page opened too, and the fresh one is no page’s', async () => {
    await run(false, false);
    let told = 0;
    context.onOpenedTab(() => {
      told += 1;
    });
    await browser.newPage();
    expect(told).toBe(1);
    await run(true, true);
    expect(browser.pages()).toEqual([context.page]);
    expect(told).toBe(1);
    expect(context.worn).toBeNull();
  });

  it('are opened until one is in a process no page was in', async () => {
    await run(false, false);
    // A process a service worker holds, without a tab: Firefox takes it first.
    browser.running.push(90);
    browser.shared = [90];
    const { opened } = browser;
    await run(true, true);
    expect(browser.opened).toBe(opened + 2);
    expect(await printed()).toBe(true);
    expect(browser.running).toHaveLength(1);
  });

  it('are opened once more where a page before opened another meanwhile', async () => {
    await run(false, false);
    const { newPage, opened } = browser;
    let late = 1;
    browser.newPage = () => {
      if (late-- > 0) {
        browser.tab();
        browser.running.push(90);
      }
      return newPage();
    };
    browser.outlive = (before) => {
      const only = browser.running.length === 1 && browser.since(before).length === 1;
      browser.running = browser.running.filter((pid) => pid !== 90);
      return Promise.resolve(only);
    };
    await run(true, true);
    expect(browser.opened).toBe(opened + 3);
    expect(await printed()).toBe(true);
    expect(context.worn).toBeNull();
  });

  it.each([
    ['a tab', () => browser.unreported.push({})],
    ['a process', () => browser.running.push(91)],
  ])('are opened once more where %s comes after the last look at it', async (_what, come) => {
    await run(false, false);
    const { opened, outlive } = browser;
    let turns = 0;
    browser.outlive = async (before) => {
      browser.running = browser.running.filter((pid) => pid !== 91);
      const only = await outlive(before);
      turns += 1;
      if (turns === 1) {
        come();
      }
      return only;
    };
    await run(true, true);
    expect(browser.opened).toBe(opened + 2);
    expect(await printed()).toBe(true);
    expect(context.worn).toBeNull();
  });

  it.each([
    ['a process of a page before stays', { ends: false }],
    ['every fresh tab shares a process with a page before', { shared: [1, 1, 1] }],
    ['the fresh tab does not answer', { answers: false }],
  ])('print nothing where %s, and the browser is to be replaced', async (_what, state) => {
    await run(false, false);
    Object.assign(browser, state);
    await run(true, true);
    expect(await printed()).toBe(false);
    expect(context.worn).toContain('may still print');
    // The next request does not make that good.
    browser.ends = true;
    await run(true, false);
    expect(context.worn).toContain('may still print');
  });

  it('are closed though the driver has not reported them', async () => {
    await run(false, false);
    browser.unreported = [{}, {}];
    await run(true, true);
    expect(browser.unreported).toEqual([]);
    expect(await printed()).toBe(true);
    expect(context.worn).toBeNull();
  });

  it.each([
    ['one the driver has not reported stays', { unreported: [{}], closes: false }],
    ['the driver cannot name them all', { others: () => null }],
    ['a page does not take note that its prints are listened to', { notes: false }],
  ])('print nothing where %s, and nothing hangs', { timeout: 15_000 }, async (_what, state) => {
    await run(false, false);
    Object.assign(browser, state);
    // The parts hold what the browser had.
    Object.assign((context as unknown as { parts: object }).parts, { otherTabs: browser.others });
    await run(true, true);
    expect(await printed()).toBe(false);
    expect(context.worn).not.toBeNull();
  });

  it('are given up on where the browser opens none', async () => {
    await run(false, false);
    vi.useFakeTimers();
    try {
      browser.newPage = () => new Promise(() => undefined);
      const ran = expect(run(true, true)).rejects.toMatchObject({ code: 'internal' });
      await vi.advanceTimersByTimeAsync(20_000);
      await ran;
    } finally {
      vi.useRealTimers();
    }
    expect(context.worn).toContain('did not open a tab');
  });

  const strangers = () => (context as unknown as { watch: { strangers: boolean } }).watch.strangers;

  it('tell of one that came with nothing clicked, also once it is closed', async () => {
    context.onOpenedTab(() => undefined);
    await run(false, true);
    expect(strangers()).toBe(false);
    browser.led = true;
    const tab = await browser.newPage();
    await tab.close();
    expect(strangers()).toBe(true);
  });

  it('take those a flow’s page led to for the flow’s, and no other', async () => {
    Object.assign(context, { pageSession: { flow: session(false), close: () => undefined } });
    await context.flow(flowOf(true, []), env, () => undefined);
    browser.led = true;
    browser.unreported = [{}];
    expect(strangers()).toBe(false);
    browser.led = false;
    expect(strangers()).toBe(true);
  });

  it.each([true, false])(
    'are known in a flow also once they are closed, one its page led to: %s',
    async (led) => {
      context.onOpenedTab(() => undefined);
      Object.assign(context, { pageSession: { flow: session(false), close: () => undefined } });
      await context.flow(flowOf(true, []), env, () => undefined);
      browser.led = led;
      const tab = await browser.newPage();
      await tab.close();
      expect(strangers()).toBe(!led);
    },
  );

  it('print in the tab that replaced one of the same name', async () => {
    await run(false, true, 'job');
    const before = (context as unknown as { printer: object }).printer;
    // Its load could not be stopped, or it answers nothing.
    browser.answers = false;
    const { newPage } = browser;
    browser.newPage = () => {
      browser.answers = true;
      return newPage();
    };
    await run(true, true, 'job');
    expect((context as unknown as { printer: object }).printer).not.toBe(before);
    expect(await printed()).toBe(true);
    expect(browser.scripts).toBe(1);
  });

  it('print nothing where one was kept from a page nobody listened to, and the browser is to be replaced then', async () => {
    await run(false, false, 'job');
    await run(false, true, 'job');
    expect(context.worn).toBeNull();
    await expect(context.pdf()).rejects.toMatchObject({ name: 'EngineError', sent: false });
    expect(context.worn).toContain('a tab kept from before');
  });

  it('ask a page that was listened to for its prints before the next page of its job', async () => {
    await run(false, true, 'job');
    const said = { deaf: () => (context as unknown as { watch: { deaf: boolean } }).watch.deaf };
    await run(false, true, 'job');
    expect(said.deaf()).toBe(false);
    browser.answers = false;
    await run(false, true, 'job');
    expect(said.deaf()).toBe(true);
  });

  it('leave no printed page behind, one written as the browser closes neither', async () => {
    browser.close = () => writeFile(path.join(dir, 'page.pdf'), '%PDF');
    await context.close();
    expect(released).toEqual([['heads.json']]);
    await expect(access(dir)).rejects.toThrow();
  });

  it('wear the browser out once they printed more than its directory is to hold', async () => {
    const file = path.join(dir, 'page.pdf');
    await writeFile(file, '%PDF');
    expect(context.worn).toBeNull();
    await truncate(file, 300 * 1024 * 1024);
    expect(context.worn).toBe('its pages printed 300 MB that nobody asked for');
  });
});
