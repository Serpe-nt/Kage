import { EventEmitter } from 'node:events';
import { access, mkdtemp, readdir, rm, truncate, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { KeptHeads, makeDownloadDir, silentLog } from '@kage/engine-core';
import type { BrowserContext, Page } from 'playwright-core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { FirefoxContext, type FirefoxContextParts } from './context.js';
import { PRINTED_FILE, makePrintDir, printDirName } from './print-dir.js';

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
  held = false;
  /** Ends the moment the open tab's window is without the focus. */
  backAgain: () => void = () => undefined;
  aways: number[] = [];
  leave = (ms: number) => {
    this.aways.push(ms);
    return new Promise<boolean>((resolve) => {
      this.backAgain = () => {
        resolve(true);
      };
    });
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

/** A browser that only opens and closes tabs. */
class FakeBrowser extends EventEmitter {
  tabs: object[] = [];
  /** Tabs of pages that the driver has not reported: their first document has not begun. */
  unreported: object[] = [];
  /** Whether those can be closed. */
  closes = true;
  /** The open tab. */
  open: () => unknown = () => undefined;

  tab(): Page {
    const page = Object.assign(new EventEmitter(), {
      isClosed: () => !this.tabs.includes(page),
      frames: () => [page],
      parentFrame: () => null,
      evaluate: () => Promise.resolve(undefined),
      close: () => {
        this.tabs = this.tabs.filter((tab) => tab !== page);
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
  close = () => Promise.resolve();
}

describe('the tabs of a Firefox browser and its PDFs (F262)', () => {
  let root = '';
  let dir = '';
  let browser: FakeBrowser;
  let windows: FakeWindows;
  let context: FirefoxContext;
  let released: string[][];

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
      paper: 'letter',
      otherTabs: browser.others,
      onTabOpened: browser.onTabOpened,
      keptHeads: KeptHeads.parse(null),
      keptHeadsPath: path.join(root, 'heads.json'),
      cacheEntries: path.join(root, 'entries'),
      bodies: {
        want: () => undefined,
        visits: () => undefined,
        hear: () => undefined,
        read: () => Promise.resolve(null),
        apart: <T>(work: () => Promise<T>) => work(),
        close: () => undefined,
      },
      browserVersion: '156.0.1',
      applied: {},
      personaSeed: '00'.repeat(32),
      display: ':0',
      menuBar: 0,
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

  it('are one again where the session asks for a fresh one, which is no page’s', async () => {
    let told = 0;
    context.onOpenedTab(() => {
      told += 1;
    });
    const before = context.page;
    await context.freshPage();
    expect(context.page).not.toBe(before);
    expect(browser.pages()).toEqual([context.page]);
    expect(told).toBe(0);
    expect(context.worn).toBeNull();
  });

  it('are given up on where the browser opens none', async () => {
    vi.useFakeTimers();
    try {
      browser.newPage = () => new Promise(() => undefined);
      const ran = expect(context.freshPage()).rejects.toMatchObject({ code: 'internal' });
      await vi.advanceTimersByTimeAsync(20_000);
      await ran;
    } finally {
      vi.useRealTimers();
    }
    expect(context.worn).toContain('did not open a tab');
  });

  it('are closed as a request ends, those the driver has not reported too (F280)', async () => {
    const said: boolean[] = [];
    context.onOpenedTab((pending) => said.push(pending));
    browser.unreported = [{}, {}];
    await context.closeOtherTabs();
    expect(browser.unreported).toEqual([]);
    // The driver reports them as they close: they had no page.
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(said).toEqual([]);
    expect(context.worn).toBeNull();
  });

  it.each([
    ['this context closed it once its first document had begun', { began: true }],
    ['it closed by itself', null],
  ])('are told of where the driver reports one as it closes, and %s', async (_what, tab) => {
    const said: boolean[] = [];
    context.onOpenedTab((pending) => said.push(pending));
    if (tab === null) {
      browser.emit('page', closedPage({}));
    } else {
      browser.unreported = [tab];
      await context.closeOtherTabs();
      await new Promise((resolve) => setTimeout(resolve, 60));
    }
    expect(said).toEqual([false]);
  });

  it.each([
    ['one stays', false],
    ['nobody can tell them', null],
  ])('make the browser one to replace where %s', async (_what, closes) => {
    browser.unreported = [{}];
    if (closes === null) {
      Object.assign((context as unknown as { parts: object }).parts, { otherTabs: () => null });
    } else {
      browser.closes = closes;
    }
    await context.closeOtherTabs();
    expect(context.worn).toContain('did not close, or nobody can tell');
    // Where the browser ended, that is why.
    browser.emit('close');
    expect(context.worn).toBe('the browser ended');
  });

  it('cost a request nothing where there are none', async () => {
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
    browser.opens();
    expect(said).toEqual([true]);
    // A fresh tab of the context's own.
    await context.freshPage();
    expect(said).toEqual([true]);
  });

  it('take the time that readies the page off the print’s (F356)', async () => {
    const { printer } = context as unknown as {
      printer: { print(ms?: number, askedAt?: number): Promise<Buffer> };
    };
    const given: [number | undefined, number][] = [];
    printer.print = (ms, askedAt) => {
      given.push([ms, performance.now() - (askedAt ?? 0)]);
      return Promise.resolve(Buffer.from(''));
    };
    windows.activate = async () => {
      await new Promise((resolve) => setTimeout(resolve, 200));
      return null;
    };
    await context.pdf({}, 5_000);
    await context.pdf({});
    expect(given.map(([ms]) => ms)).toEqual([5_000, undefined]);
    for (const [, since] of given) {
      // About 200 ms: a timer may be over a little before its time (F481).
      expect(since).toBeGreaterThan(150);
    }
  });

  it('give the browser’s window the keyboard again once they are closed, as a window manager does where a window closes', async () => {
    browser.unreported = [{}];
    windows.times = 0;
    await context.closeOtherTabs();
    // At once: the driver reports none of them as it closes, before its first document.
    expect([browser.unreported, windows.times]).toEqual([[], 1]);
  });

  it('are left to the context while it opens a tab of its own, which is among them', async () => {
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

  it('go behind the open tab only once Firefox hid its page for them, and within a time (F533)', async () => {
    const order: string[] = [];
    let says: string[] = [];
    Object.assign(context.page, {
      evaluate: () => {
        const one = says.length > 1 ? says.shift() : says[0];
        order.push(one ?? '');
        return Promise.resolve(one);
      },
      bringToFront: () => {
        order.push('tab');
        return Promise.resolve();
      },
    });
    const fronted = async (...stands: string[]) => {
      order.length = 0;
      says = stands;
      const began = performance.now();
      await context.front();
      return performance.now() - began;
    };
    // With no other tab, or beside a window of its own, there is none to wait for.
    await fronted('visible');
    expect(order).toEqual(['tab']);
    browser.tab();
    windows.beside = true;
    await fronted('visible');
    expect(order).toEqual(['tab']);
    windows.beside = false;
    await fronted('focused', 'visible', 'visible', 'hidden');
    expect(order).toEqual(['focused', 'visible', 'visible', 'hidden', 'tab']);
    await fronted('focused');
    expect(order).toEqual(['focused', 'focused', 'tab']);
    expect(await fronted('visible')).toBeGreaterThan(650);
    expect(order.at(-1)).toBe('tab');
    // It stays as it is: not waited for again, until it was another.
    await fronted('visible');
    expect(order).toEqual(['visible', 'tab']);
    await fronted('hidden');
    await fronted('visible', 'hidden');
    expect(order).toEqual(['visible', 'hidden', 'tab']);
    // Nor until another tab opens: with no flow, the session closes the tabs there are.
    await fronted('visible');
    const { times } = windows;
    browser.emit('page', browser.tab());
    await vi.waitFor(() => {
      expect([context.otherTabs(), windows.times]).toEqual([[], times + 1]);
    });
    browser.tab();
    await fronted('visible', 'hidden');
    expect(order).toEqual(['visible', 'hidden', 'tab']);
    // One that does not answer holds the persona no longer.
    Object.assign(context.page, { evaluate: () => new Promise(() => undefined) });
    expect(await fronted()).toBeLessThan(1500);
    expect(order).toEqual(['tab']);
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
    await context.freshPage();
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

  describe('one behind the open tab that takes its focus as it loads (F668)', () => {
    let own: string | null;
    let late: string | null;
    const says = (page: object, what: () => string | null) => {
      Object.assign(page, {
        evaluate: () => {
          const said = what();
          return said === null
            ? Promise.reject(new Error('between two documents'))
            : Promise.resolve(said);
        },
      });
    };
    beforeEach(() => {
      own = 'visible';
      late = 'field';
      windows.grey = false;
      says(context.page, () => own);
      says(browser.tab(), () => late);
    });

    it('is told from a tab in front, and from what is the browser’s own', async () => {
      expect(await context.robbed()).toBe(true);
      for (const [stands, behind] of [
        ['focused', 'field'],
        ['hidden', 'field'],
        [null, 'field'],
        ['visible', 'shown'],
        ['visible', 'none'],
        ['visible', null],
      ] as const) {
        own = stands;
        late = behind;
        expect([stands, behind, await context.robbed()]).toEqual([stands, behind, false]);
      }
      own = 'visible';
      late = 'field';
      const ways: Partial<FakeWindows>[] = [
        { beside: true },
        { held: true },
        { awaited: true },
        { watched: false },
        { has: false },
        { grey: true },
      ];
      for (const way of ways) {
        const before = Object.fromEntries(
          Object.keys(way).map((key) => [key, windows[key as keyof FakeWindows]]),
        );
        Object.assign(windows, way);
        expect([way, await context.robbed()]).toEqual([way, false]);
        Object.assign(windows, before);
      }
      expect(await context.robbed()).toBe(true);
      // Firefox changes to another tab, one it tells nobody of: the page is shown for a moment still.
      setTimeout(() => {
        own = 'hidden';
      }, 300);
      expect(await context.robbed()).toBe(false);
      own = 'visible';
      // With no other tab nobody could have taken it.
      browser.tabs = browser.tabs.filter((tab) => tab === context.page);
      expect(await context.robbed()).toBe(false);
    });

    it('counts as something that came in front, once each time, while it loads', async () => {
      own = 'focused';
      const page = browser.tab();
      says(page, () => late);
      // The session closes a tab that comes outside a flow: this one stays.
      Object.assign(page, { close: () => Promise.resolve() });
      browser.emit('page', page);
      await new Promise((resolve) => setTimeout(resolve, 250));
      expect(context.comings()).toBe(0);
      const from = performance.now();
      own = 'visible';
      await vi.waitFor(() => {
        expect(context.comings()).toBe(1);
      }, 3000);
      expect(context.cameAt(0)).toBeGreaterThanOrEqual(from);
      await new Promise((resolve) => setTimeout(resolve, 1200));
      expect(context.comings()).toBe(1);
    });

    it('is gone away from once at a time, and nothing is put in front meanwhile', async () => {
      const raised = vi.fn(() => Promise.resolve());
      Object.assign(context.page, { bringToFront: raised });
      const going = [context.leave(600), context.leave(900)];
      own = 'focused';
      const front = context.front();
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect([windows.aways, raised.mock.calls.length, windows.times]).toEqual([[600], 0, 0]);
      windows.backAgain();
      expect(await Promise.all(going)).toEqual([true, true]);
      await front;
      expect([raised.mock.calls.length, windows.times]).toEqual([1, 1]);
    });
  });

  it('are watched until the context closes, and no longer (F282)', async () => {
    expect(windows.ended).toBe(0);
    await context.close();
    expect(windows.ended).toBe(1);
  });

  it('leave no printed page behind, one written as the browser closes neither', async () => {
    browser.close = () => writeFile(path.join(dir, PRINTED_FILE), '%PDF');
    await context.close();
    expect(released).toEqual([['heads.json']]);
    await expect(access(dir)).rejects.toThrow();
  });

  it('wear the browser out once they printed more than its directory is to hold', async () => {
    const file = path.join(dir, PRINTED_FILE);
    await writeFile(file, '%PDF');
    expect(context.worn).toBeNull();
    await truncate(file, 300 * 1024 * 1024);
    expect(context.worn).toBe('its pages printed 300 MB that nobody asked for');
  });
});
