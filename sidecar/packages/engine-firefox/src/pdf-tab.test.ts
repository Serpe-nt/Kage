import { EventEmitter } from 'node:events';
import { access, mkdtemp, readdir, rm, truncate, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { FlowRequest, NavigateRequest } from '@kage/contract';
import { KeptHeads, makeDownloadDir, silentLog, type OperationEnv } from '@kage/engine-core';
import type { BrowserContext, Page } from 'playwright-core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { FirefoxContext, type FirefoxContextParts } from './context.js';
import type { PageProcess } from './page-processes.js';
import { makePrintDir, printDirName } from './print-dir.js';
import type { PrintWatch } from './print-watch.js';

/** A tab the driver reports as it closes, which it keeps as `kept`. */
const closedPage = (kept: object) =>
  Object.assign(new EventEmitter(), {
    isClosed: () => true,
    _connection: { toImpl: () => kept },
  });

/**
 * The windows of the display, as the context sees them (F271): no display
 * here. Each fresh tab comes in a window of its own; the open tab's is the
 * one raised and given the focus.
 */
class FakeWindows {
  times = 0;
  next = 100;
  shownNow: number[] = [];
  adopted: number[] = [];
  activated: (number | null)[] = [];
  current: number | null = null;
  /** Whether a window opened that the persona has not left. */
  beside = false;
  /** Whether the display is watched. */
  watched = true;
  /** Whether a modal dialog alone keeps the open tab from the keys. */
  alone = false;
  withheld = () => Promise.resolve(this.alone);
  comings = 0;
  cameAt: (nth: number) => number | undefined = () => undefined;
  awaited = false;
  /** Whether the open tab's window has the keys. */
  has = true;
  keys = () => Promise.resolve(this.has);
  /** Whether the open tab's window is greyed out as a whole. */
  grey = true;
  greyed = () => Promise.resolve(this.grey);
  ended = 0;
  end = () => {
    this.ended += 1;
  };
  shown = () => Promise.resolve([...this.shownNow]);
  adopt = (before: readonly number[] | null) => {
    const fresh = this.shownNow.filter((window) => !(before ?? this.shownNow).includes(window));
    if (fresh[0] !== undefined) {
      this.current = fresh[0];
      this.adopted.push(fresh[0]);
    }
    return Promise.resolve();
  };
  activate = () => {
    this.times += 1;
    this.activated.push(this.current);
    return Promise.resolve(this.current);
  };
}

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
      isClosed: () => !this.tabs.includes(page),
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
    this.opens();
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
          if (this.closes && this.reportsClosing) {
            // The driver reports a tab also as it closes, a while after.
            setTimeout(() => {
              this.emit('page', closedPage(tab));
            }, 30);
          }
          return Promise.resolve();
        },
        kept: tab,
      })),
    ].map((tab) => ({
      own: this.led,
      close: () => tab.close(),
      kept: 'kept' in tab ? tab.kept : tab,
      // A reported tab's document began; an unreported one's where it says so.
      began: 'kept' in tab ? (tab.kept as { began?: boolean }).began === true : true,
    }));
  /** Whether the driver reports a tab that has not answered as it closes. */
  reportsClosing = true;
  /** Those that hear of a tab as Firefox opens it. */
  hear: (() => void)[] = [];
  onTabOpened = (listener: () => void) => {
    this.hear.push(listener);
    return true;
  };
  /** Firefox opens a tab. */
  opens(): void {
    for (const listener of this.hear) {
      listener();
    }
  }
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
  let windows: FakeWindows;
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
    const why = await context.pdf({}).then(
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
    windows = new FakeWindows();
    // Each tab the context opens comes in a window of its own.
    const opened = browser.newPage;
    browser.newPage = () => {
      windows.next += 1;
      windows.shownNow.push(windows.next);
      return opened();
    };
    released = [];
    context = new FirefoxContext({
      context: browser as unknown as BrowserContext,
      page: browser.tab(),
      printDir: dir,
      processes: browser,
      otherTabs: browser.others,
      onTabOpened: browser.onTabOpened,
      keptHeads: KeptHeads.parse(null),
      keptHeadsPath: path.join(root, 'heads.json'),
      cacheEntries: path.join(root, 'entries'),
      browserVersion: '156.0.1',
      applied: {},
      personaSeed: '00'.repeat(32),
      display: ':0',
      windows,
      selftestPages: [],
      downloadDir: await makeDownloadDir(),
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

  it('go with a browser that ended of itself, which is replaced', () => {
    expect(context.worn).toBeNull();
    browser.emit('close');
    expect(context.worn).toBe('the browser ended');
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
    context.onOpenedTab((pending) => {
      told += pending ? 0 : 1;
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

  it('tell of any that is there where nothing was clicked, the page’s own too', async () => {
    await run(false, true);
    expect(strangers()).toBe(false);
    browser.led = true;
    browser.unreported = [{}];
    expect(strangers()).toBe(true);
  });

  /** A page of a crawl come to by a click, which also opened a tab that has not answered. */
  const clickedPage = async (behavior: object = { entry: { strategy: 'link' } }) => {
    context.onOpenedTab(() => undefined);
    await run(false, true, 'job');
    Object.assign(context, {
      pageSession: {
        navigate: () => {
          browser.led = true;
          browser.unreported = [{}];
          return Promise.resolve();
        },
        close: () => undefined,
      },
    });
    await context.navigate({ ...asks(true, 'job'), behavior }, env);
    expect(strangers()).toBe(false);
  };

  it('are the request’s own where the answer to a consent dialog led to one, and no other', async () => {
    await clickedPage({ consent: { answer: 'reject', platforms: [], text: null } });
    // One that nobody is named for is another request's all the same.
    browser.led = false;
    expect(strangers()).toBe(true);
  });

  it('are closed as a request ends, those the driver has not reported too, which costs the next page of a crawl nothing', async () => {
    await clickedPage();
    // As the session does as the request ends (F280).
    await context.closeOtherTabs();
    expect(browser.unreported).toEqual([]);
    // The driver reports them as they close, after the next page asked for nothing to be clicked.
    await run(false, true, 'job');
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(strangers()).toBe(false);
    expect(context.worn).toBeNull();
  });

  it('are another request’s where one is reported as it closed whose first document had begun', async () => {
    const said: boolean[] = [];
    context.onOpenedTab((pending) => said.push(pending));
    await run(false, true, 'job');
    browser.unreported = [{ began: true }];
    await context.closeOtherTabs();
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(said).toEqual([false]);
    expect(strangers()).toBe(true);
  });

  it('are another request’s where one was reported as it closed by itself, with nothing clicked', async () => {
    const said: boolean[] = [];
    context.onOpenedTab((pending) => said.push(pending));
    await run(false, true, 'job');
    browser.emit('page', closedPage({}));
    expect(said).toEqual([false]);
    expect(strangers()).toBe(true);
  });

  it.each([
    ['one stays', false],
    ['nobody can tell them', null],
  ])('make the browser one to replace where %s', async (_what, closes) => {
    await run(false, true, 'job');
    browser.unreported = [{}];
    if (closes === null) {
      Object.assign((context as unknown as { parts: object }).parts, { otherTabs: () => null });
    } else {
      browser.closes = closes;
    }
    await context.closeOtherTabs();
    expect(context.worn).toContain('did not close, or nobody can tell');
    expect(await printed()).toBe(false);
    // Where the browser ended, that is why.
    browser.emit('close');
    expect(context.worn).toBe('the browser ended');
  });

  it('cost a request nothing where there are none', async () => {
    await run(false, true, 'job');
    const others = vi.fn(browser.others);
    Object.assign((context as unknown as { parts: object }).parts, { otherTabs: others });
    await context.closeOtherTabs();
    expect(others).toHaveBeenCalledOnce();
    expect(context.worn).toBeNull();
  });

  it('are none of the page’s any more where the driver reports one as it closes (F338)', () => {
    expect(context.otherTabs()).toEqual([]);
    const other = browser.tab();
    expect(context.otherTabs()).toEqual([other]);
    browser.tabs.push(closedPage({}));
    expect(context.otherTabs()).toEqual([other]);
  });

  it('are told of as Firefox opens them, before their site answered, but not the tab the context opens itself', async () => {
    const said: boolean[] = [];
    context.onOpenedTab((pending) => said.push(pending));
    await run(false, false);
    browser.opens();
    expect(said).toEqual([true]);
    // A fresh tab of the context's own.
    await run(true, false);
    expect(said).toEqual([true]);
  });

  it('let the next page of a crawl print once none of a tab that is gone can', async () => {
    await clickedPage();
    browser.opens();
    // Its process ends a while after its tab.
    browser.running.push(90);
    await context.closeOtherTabs();
    await run(false, true, 'job');
    setTimeout(() => {
      browser.running = browser.running.filter((pid) => pid !== 90);
    }, 100);
    expect(await printed()).toBe(true);
    expect(browser.running).toHaveLength(1);
    expect(context.worn).toBeNull();
  });

  it.each([
    ['its process stays', () => browser.running.push(90)],
    ['the open page does not answer', () => (browser.answers = false)],
  ])(
    'print nothing where one that opened is gone, whoever closed it, and %s',
    async (_what, holds) => {
      await run(false, true, 'job');
      holds();
      // Nothing opened yet: what is there is no page's that is gone.
      const tabs = context as unknown as { goneTabsPrintNoMore(): Promise<boolean> };
      expect(await tabs.goneTabsPrintNoMore()).toBe(true);
      browser.opens();
      await expect(context.pdf({})).rejects.toThrow('is gone, and its page may still print');
      expect(context.worn).toContain('is gone, and its page may still print');
    },
  );

  it('are told of to a print that waits for its images where one opened and went unreported (F345)', async () => {
    await run(false, true);
    const { watch } = context as unknown as { watch: PrintWatch };
    browser.closes = false;
    browser.unreported = [{}];
    browser.opens();
    expect([watch.hidden, watch.lapsed]).toEqual([true, false]);
    browser.unreported = [];
    expect([watch.hidden, watch.lapsed]).toEqual([false, true]);
  });

  it('are told of a tab that went even once it can print nothing more (F345)', async () => {
    await run(false, true);
    const { watch } = context as unknown as { watch: PrintWatch };
    const tabs = context as unknown as { goneTabsPrintNoMore(): Promise<boolean> };
    expect(await tabs.goneTabsPrintNoMore()).toBe(true);
    expect(watch.lapsed).toBe(false);
    browser.opens();
    expect(await tabs.goneTabsPrintNoMore()).toBe(true);
    // A print it began may still wait for an image.
    expect(watch.lapsed).toBe(true);
  });

  it('take the time that readies the page off the time for its images (F356)', async () => {
    await run(false, true);
    const { printer } = context as unknown as { printer: { print(ms?: number): Promise<Buffer> } };
    const given: (number | undefined)[] = [];
    printer.print = (ms) => {
      given.push(ms);
      return Promise.resolve(Buffer.from(''));
    };
    Object.assign(context, {
      goneTabsPrintNoMore: async () => {
        await new Promise((resolve) => setTimeout(resolve, 200));
        return true;
      },
    });
    await context.pdf({}, 5_000);
    await context.pdf({});
    // About 200 ms less: a timer may be over a little before its time (F481).
    expect(given[0]).toBeLessThan(4_900);
    expect(given[0]).toBeGreaterThan(2_000);
    expect(given[1]).toBeUndefined();
  });

  it('print nothing where one goes while the page is waited for to have the keys', async () => {
    await run(false, true, 'job');
    const { press } = (
      context as unknown as { printer: { press: (sent: () => void) => Promise<void> } }
    ).printer;
    browser.unreported = [{}];
    browser.opens();
    Object.assign(context.page, {
      evaluate: () => {
        browser.unreported = [];
        return Promise.resolve(true);
      },
    });
    const sent = vi.fn();
    await expect(press(sent)).rejects.toThrow('is gone, and its page may still print');
    expect(sent).not.toHaveBeenCalled();
    expect(context.worn).toContain('is gone, and its page may still print');
  });

  it('give the browser’s window the keyboard again once they are closed, as a window manager does where a window closes', async () => {
    await run(false, false);
    browser.unreported = [{}];
    windows.times = 0;
    await context.closeOtherTabs();
    // At once: the driver reports none of them as it closes, before its first document.
    expect([browser.unreported, windows.times]).toEqual([[], 1]);
  });

  it('are left to the context while it opens a tab of its own, which is among them', async () => {
    await run(false, false);
    browser.unreported = [{}];
    const asked: Promise<void>[] = [];
    const opens = browser.newPage;
    browser.newPage = () => {
      // The session asks for them to be closed as the fresh tab opens.
      const fresh = opens();
      asked.push(context.closeOtherTabs());
      return fresh;
    };
    await context.freshPage();
    await Promise.all(asked);
    expect((context.page as unknown as Page).isClosed()).toBe(false);
    expect(browser.unreported).toHaveLength(1);
    expect(context.worn).toBeNull();
  });

  it('leave the keys to the open tab, which is brought to the front where another is there', async () => {
    await run(false, true);
    const raised = vi.fn(() => Promise.resolve());
    Object.assign(context.page, { bringToFront: raised });
    await context.pdf({}).catch(() => undefined);
    expect(raised).not.toHaveBeenCalled();
    // A dialog of the browser's may have the keyboard: the window has it back.
    expect(windows.times).toBe(1);
    browser.unreported = [{}];
    await context.pdf({}).catch(() => undefined);
    expect(raised).toHaveBeenCalledOnce();
    expect(windows.times).toBe(2);
  });

  it('give the keyboard to the window of the fresh tab, not to one that is going or the largest (F271)', async () => {
    windows.shownNow = [7];
    windows.current = 7;
    await context.freshPage();
    // The fresh tab's window is the one shown since; the old one goes with its tab.
    expect(windows.adopted).toEqual([101]);
    expect(windows.activated.at(-1)).toBe(101);
    await context.freshPage();
    expect(windows.adopted).toEqual([101, 102]);
    expect(windows.activated.at(-1)).toBe(102);
  });

  it('raise the open tab’s window above a window a page opened, once the tab is selected (F281)', async () => {
    windows.current = 7;
    const order: string[] = [];
    Object.assign(context.page, {
      bringToFront: () => {
        order.push('tab');
        return Promise.resolve();
      },
    });
    windows.activate = () => {
      order.push(`window ${String(windows.current)}`);
      return Promise.resolve(windows.current);
    };
    await context.front();
    expect(order).toEqual(['tab', 'window 7']);
  });

  it('go behind the open tab only once the page of one that just opened has the focus, and within a time (F282)', async () => {
    const order: string[] = [];
    Object.assign(context.page, {
      bringToFront: () => {
        order.push('tab');
        return Promise.resolve();
      },
    });
    // Not told of to the session, which would close it outside a flow.
    const popup = browser.tab();
    // Without the focus, not to be asked for a moment, then with it.
    const answers = [
      () => Promise.resolve(false),
      () => Promise.reject(new Error('between two documents')),
      () => Promise.resolve(true),
    ];
    Object.assign(popup, {
      evaluate: (expression: string) => {
        order.push(expression);
        return (answers.shift() ?? (() => new Promise(() => undefined)))();
      },
    });
    const asked = 'document.hasFocus()';
    windows.beside = true;
    await context.front();
    expect(order).toEqual([asked, asked, asked, 'tab']);
    // Left before, it is not asked again, whatever other window opened.
    order.length = 0;
    await context.front();
    expect(order).toEqual(['tab']);
    // One that never answers holds the persona for a moment only.
    order.length = 0;
    const stuck = browser.tab();
    Object.assign(stuck, { evaluate: (popup as unknown as { evaluate: unknown }).evaluate });
    const began = performance.now();
    await context.front();
    expect([new Set(order.slice(0, -1)), order.at(-1)]).toEqual([new Set([asked]), 'tab']);
    expect(order.length).toBeLessThan(8);
    expect(performance.now() - began).toBeGreaterThan(400);
    expect(performance.now() - began).toBeLessThan(2000);
    // Back at the tab already, none is asked.
    order.length = 0;
    windows.beside = false;
    browser.tab();
    await context.front();
    expect(order).toEqual(['tab']);
  });

  it('and nothing else keep the page from the focus where a message in its own window does (F389)', async () => {
    const covered = async () => {
      const inside = context as unknown as { messageIn(): Promise<unknown> };
      return (await inside.messageIn()) === context.page;
    };
    let answer: () => Promise<boolean> = () => Promise.resolve(false);
    Object.assign(context.page, { evaluate: () => answer() });
    expect(await covered()).toBe(true);
    // The page has the focus, is between two documents, or never answers.
    for (const other of [
      () => Promise.resolve(true),
      () => Promise.reject(new Error('between two documents')),
      () => new Promise<never>(() => undefined),
    ]) {
      answer = other;
      expect(await covered()).toBe(false);
    }
    answer = () => Promise.resolve(false);
    // Something else has it, or nobody can tell.
    const others: Partial<FakeWindows>[] = [
      { beside: true },
      { awaited: true },
      { alone: true },
      { has: false },
      { watched: false },
      { grey: false },
    ];
    for (const other of others) {
      const was = Object.fromEntries(
        Object.keys(other).map((key) => [key, windows[key as keyof FakeWindows]]),
      );
      Object.assign(windows, other);
      expect(await covered(), JSON.stringify(other)).toBe(false);
      Object.assign(windows, was);
    }
    expect(await covered()).toBe(true);
    browser.unreported.push({});
    expect(await covered()).toBe(false);
    browser.unreported = [];
    expect(await covered()).toBe(true);
    browser.tab();
    expect(await covered()).toBe(false);
  });

  it('are left only once each has had the focus, or was waited for (F282)', async () => {
    Object.assign(context.page, { bringToFront: () => Promise.resolve() });
    const asked: string[] = [];
    const opens = (name: string, answers: boolean[]) => {
      const page = browser.tab();
      Object.assign(page, {
        evaluate: () => {
          asked.push(name);
          return Promise.resolve(answers.shift() ?? false);
        },
      });
    };
    windows.beside = true;
    // On a clock of the test's own, whatever the machine is at.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    try {
      const fronted = async () => {
        const began = performance.now();
        let took = 0;
        const going = context.front().then(() => {
          took = performance.now() - began;
        });
        await vi.advanceTimersByTimeAsync(1000);
        await going;
        return took;
      };
      // Of two that open together the second has it after the first.
      opens('one', [true]);
      opens('two', [false, false, true]);
      await fronted();
      expect(asked).toEqual(['one', 'two', 'two', 'two']);
      asked.length = 0;
      // One never does: waited for a little longer than the other.
      opens('three', [true]);
      opens('four', []);
      expect(await fronted()).toBeLessThan(200);
      expect(asked.slice(0, 3)).toEqual(['three', 'four', 'four']);
    } finally {
      vi.useRealTimers();
    }
    // Where the persona is beside none, nothing is asked, and none is taken for left.
    asked.length = 0;
    opens('five', [true]);
    windows.beside = false;
    await context.front();
    expect(asked).toEqual([]);
    windows.beside = true;
    await context.front();
    expect(asked).toEqual(['five']);
  });

  it('are behind the page before the keys that print it go out, also one nobody told of (F282)', async () => {
    const { holdsKeys } = context as unknown as { holdsKeys: () => Promise<boolean> };
    const holds = () => holdsKeys.call(context);
    let answers: (() => Promise<unknown>)[] = [];
    let fronts = 0;
    const says = (...focused: boolean[]) => focused.map((has) => () => Promise.resolve(has));
    Object.assign(context.page, {
      evaluate: () => (answers.shift() ?? (() => Promise.resolve(true)))(),
      bringToFront: () => {
        fronts += 1;
        return Promise.resolve();
      },
    });
    expect(await holds()).toBe(true);
    expect(fronts).toBe(0);
    // It has the focus as its window is shown, loses it to that window, and has it again.
    windows.beside = true;
    answers = says(true, false, true, true, false, true, true, true, true);
    expect(await holds()).toBe(true);
    expect([answers.length, fronts]).toEqual([0, 2]);
    // Behind a modal dialog there is nothing to wait for.
    windows.beside = false;
    windows.alone = true;
    answers = says(false);
    expect(await holds()).toBe(false);
    expect(fronts).toBe(2);
    // One that cannot be asked is printed as ever.
    answers = [() => Promise.reject(new Error('between two documents'))];
    expect(await holds()).toBe(true);
    // One that never has it is not printed: the keys would go elsewhere.
    windows.alone = false;
    answers = says(...Array<boolean>(1000).fill(false));
    expect(await holds()).toBe(false);
  });

  it('do not put the next request’s tab in front for a flow that ended meanwhile (F282)', async () => {
    const raised = vi.fn(() => Promise.resolve());
    const popup = browser.tab();
    let answer: (has: boolean) => void = () => undefined;
    Object.assign(popup, {
      evaluate: () =>
        new Promise<boolean>((resolve) => {
          answer = resolve;
        }),
    });
    windows.beside = true;
    const going = context.front();
    const next = browser.tab();
    Object.assign(next, { bringToFront: raised });
    Object.assign(context, { current: next });
    answer(true);
    await going;
    expect(raised).not.toHaveBeenCalled();
    expect(windows.times).toBe(0);
  });

  it('are counted as they come, with the windows, but for those the context opens (F382)', async () => {
    await run(true, false);
    expect([context.comings(), context.cameAt(0)]).toEqual([0, undefined]);
    const before = performance.now();
    browser.opens();
    const tab = context.cameAt(0) ?? 0;
    expect([context.comings(), tab >= before]).toEqual([1, true]);
    // One window before that tab, and one after it.
    windows.comings = 2;
    windows.cameAt = (nth) => [before - 1, tab + 1][nth];
    expect(context.comings()).toBe(3);
    expect([0, 1, 2, 3].map((nth) => context.cameAt(nth))).toEqual([
      before - 1,
      tab,
      tab + 1,
      undefined,
    ]);
  });

  it('are watched until the context closes, and no longer (F282)', async () => {
    expect(windows.ended).toBe(0);
    await context.close();
    expect(windows.ended).toBe(1);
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
    await expect(context.pdf({})).rejects.toMatchObject({ name: 'EngineError', sent: false });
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
