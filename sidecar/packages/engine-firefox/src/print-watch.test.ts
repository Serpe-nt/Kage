import { EventEmitter } from 'node:events';
import { mkdtemp, readdir, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { runInNewContext } from 'node:vm';

import type { BrowserContext, Page } from 'playwright-core';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { PrintWatch } from './print-watch.js';

/** A document: its listeners, and a world in which the driver's script runs. */
class FakeDocument {
  readonly listeners = new Map<string, Set<(event: object) => void>>();
  readonly world: Record<string, unknown>;

  constructor(
    say: (text: string) => void,
    private readonly parent: FakeDocument | null = null,
  ) {
    this.world = {
      addEventListener: (type: string, listener: (event: object) => void) => {
        this.listeners.set(type, (this.listeners.get(type) ?? new Set()).add(listener));
      },
      dispatchEvent: (event: Event) => {
        this.fire(event.type, event);
      },
      Event,
      console: { log: say },
      Date,
      crypto,
      Uint32Array,
    };
    this.world['window'] = this.world;
    this.world['document'] = { addEventListener: this.world['addEventListener'] };
  }
  parentFrame = () => this.parent;
  evaluate = (script: string) => Promise.resolve(runInNewContext(script, this.world) as unknown);
  fire(type: string, event: object): void {
    for (const listener of this.listeners.get(type) ?? []) {
      listener(event);
    }
  }
}

describe('the prints of a browser as they are seen (F262)', () => {
  let directory = '';
  let browser: EventEmitter;
  let documents: FakeDocument[];
  let tabs: object[];
  let prints: PrintWatch;
  let script = '';
  let foreign = false;
  let tabWent = false;

  beforeEach(async () => {
    directory = await mkdtemp(path.join(tmpdir(), 'kage-print-watch-'));
    const say = (text: string) => browser.emit('console', { text: () => text });
    const top = new FakeDocument(say);
    const frame = new FakeDocument(say, top);
    documents = [top, frame, new FakeDocument(say, frame)];
    const tab = {
      frames: () => documents,
      evaluate: (given: string) => documents[0]?.evaluate(given),
    };
    tabs = [tab];
    browser = Object.assign(new EventEmitter(), {
      addInitScript: (given: string) => {
        script = given;
        return Promise.resolve({
          // A page stuck in a script never takes note.
          dispose: () => {
            script = '';
            return new Promise(() => undefined);
          },
        });
      },
      pages: () => tabs,
    });
    foreign = false;
    tabWent = false;
    prints = await PrintWatch.of(
      browser as unknown as BrowserContext,
      directory,
      () => tab as unknown as Page,
      () => foreign,
      () => false,
      () => tabWent,
    );
    await Promise.all(documents.map((document) => document.evaluate(script)));
  });
  afterEach(async () => {
    prints.close();
    expect(script).toBe('');
    expect(browser.listenerCount('console')).toBe(0);
    await rm(directory, { recursive: true, force: true });
  });

  const PRINT = { isTrusted: true };
  /** A page that begins in a tab. */
  const begins = async (): Promise<FakeDocument> => {
    const page = new FakeDocument((text) => browser.emit('console', { text: () => text }));
    page.world['parent'] = page.world;
    page.world['location'] = { href: 'http://print.localhost/' };
    await page.evaluate(script);
    return page;
  };
  /** Prints a document: Firefox tells it and the frames below it. */
  const print = (which: number, asItBegins: () => void = () => undefined): void => {
    const told = documents.slice(which);
    told.forEach((document, nth) => {
      document.fire('beforeprint', PRINT);
      if (nth === 0) {
        asItBegins();
      }
    });
    told.forEach((document) => {
      document.fire('afterprint', PRINT);
    });
  };

  it('hears a print of any document, and none a page only makes up', async () => {
    documents[0]?.fire('beforeprint', PRINT);
    documents[0]?.fire('beforeprint', { isTrusted: false });
    documents[0]?.fire('afterprint', { isTrusted: false });
    browser.emit('console', {
      text: () => `kage-print-${'0'.repeat(24)} begin 1 ${String(Date.now())}`,
    });
    expect(prints.heard).toHaveLength(1);
    const own = await prints.own();
    expect(own).toEqual([{ at: expect.any(Number) as number, inKey: false }]);
    // The document reads its clock for its list, and again to tell of it (F288).
    const told = (prints.heard[0] ?? Number.NaN) - (own[0]?.at ?? Number.NaN);
    expect(told).toBeGreaterThanOrEqual(0);
    expect(told).toBeLessThan(1000);
  });

  it('counts the print of a page once, whatever frames are in it', async () => {
    print(0);
    // Whose a frame is is not known yet: each could be a print of its own.
    expect(prints.heard).toHaveLength(3);
    await prints.arm();
    expect(prints.heard).toHaveLength(1);
    // A frame's own, and what is in the frame.
    print(1);
    expect(prints.heard).toHaveLength(2);
    // The page printed itself within its print.
    print(0, () => {
      print(0);
    });
    expect(prints.heard).toHaveLength(4);
  });

  it('counts a frame’s own print that the page calls as its own begins', async () => {
    await prints.arm();
    print(0, () => {
      print(1);
    });
    expect(prints.heard).toHaveLength(2);
  });

  it('takes no frame of another page for one of the page that prints', async () => {
    await prints.arm();
    const frame = documents[1];
    // The next page is in the tab, in another process; the frame is of the one before.
    const next = new FakeDocument((text) => browser.emit('console', { text: () => text }));
    documents = [next];
    await prints.arm();
    next.fire('beforeprint', PRINT);
    frame?.fire('beforeprint', PRINT);
    next.fire('afterprint', PRINT);
    frame?.fire('afterprint', PRINT);
    expect(prints.heard).toHaveLength(2);
  });

  it('knows a print a document called as it handled the p key', async () => {
    const key = { isTrusted: true, key: 'p', eventPhase: 1 };
    documents[0]?.fire('keydown', key);
    documents[0]?.fire('beforeprint', PRINT);
    key.eventPhase = 0;
    documents[0]?.fire('beforeprint', PRINT);
    expect((await prints.own()).map((print) => print.inKey)).toEqual([true, false]);
  });

  it('listens again to a document that dropped its listeners, and once to one that did not', async () => {
    documents[0]?.listeners.clear();
    print(0);
    expect(await prints.own()).toHaveLength(0);
    await prints.arm();
    print(0);
    expect(await prints.own()).toHaveLength(1);
  });

  it('tells of a document that may have printed unheard, however long ago (F345)', async () => {
    const lapsed = async () => {
      await prints.arm();
      return prints.lapsed;
    };
    expect(await lapsed()).toBe(false);
    // A frame that goes says so while it listens, and one that comes that it does.
    const [, , last] = documents;
    last?.fire('pagehide', PRINT);
    documents = documents.slice(0, 2);
    const say = (text: string) => browser.emit('console', { text: () => text });
    const fresh = new FakeDocument(say, documents[0]);
    documents.push(fresh);
    await fresh.evaluate(script);
    expect(await lapsed()).toBe(false);
    // One that wrote itself anew goes without a word.
    fresh.listeners.clear();
    fresh.fire('pagehide', PRINT);
    documents = documents.slice(0, 2);
    expect(await lapsed()).toBe(true);
    expect(await lapsed()).toBe(true);
  });

  it('tells of a document that listened no more as it was asked, for good (F345)', async () => {
    documents[1]?.listeners.clear();
    await prints.arm();
    expect(prints.lapsed).toBe(true);
    await prints.arm();
    expect(prints.lapsed).toBe(true);
  });

  it.each([
    ['is there', false],
    ['went without a word', true],
  ])(
    'knows a document that wrote itself anew for the open page’s, and not one of a page before it: it %s (F405)',
    async (_how, goes) => {
      const say = (text: string) => browser.emit('console', { text: () => text });
      /** The last document writes itself anew, and may go then. */
      const rewrite = async () => {
        documents.at(-1)?.listeners.clear();
        if (goes) {
          documents = documents.slice(0, -1);
        }
        await prints.arm();
      };
      await prints.arm();
      expect([prints.lapsed, prints.rewrote]).toEqual([false, false]);
      await rewrite();
      expect([prints.lapsed, prints.rewrote]).toEqual([true, true]);
      // A frame that moved on as it was asked, or that runs no script, is not why.
      const odd = Object.assign(new FakeDocument(say, documents[0]), {
        evaluate: () => Promise.reject(new Error('no script')),
      });
      documents = [...documents, odd];
      await prints.arm();
      expect(prints.rewrote).toBe(true);
      documents = documents.slice(0, -1);
      // The next page begins in the same tab, and nobody asked before it did.
      const next = await begins();
      documents.forEach((document) => {
        document.fire('pagehide', PRINT);
      });
      documents = [next];
      await prints.arm();
      expect([prints.lapsed, prints.rewrote]).toEqual([true, false]);
    },
  );

  it.each(['dropped', 'missing'])(
    'holds a page to none of the one before it, which goes on beside it for a while: %s (F405)',
    async (how) => {
      const [, frame] = documents;
      const old = documents;
      documents = [await begins(), ...(how === 'dropped' && frame !== undefined ? [frame] : [])];
      old.forEach((document) => {
        if (document === frame) {
          document.listeners.clear();
        } else {
          document.fire('pagehide', PRINT);
        }
      });
      await prints.arm();
      expect([prints.lapsed, prints.rewrote]).toEqual([true, false]);
    },
  );

  it('does not hold the open page to another tab (F405)', async () => {
    documents[1]?.listeners.clear();
    await prints.arm();
    expect(prints.rewrote).toBe(true);
    // One that went.
    tabWent = true;
    expect(prints.rewrote).toBe(false);
    tabWent = false;
    expect(prints.rewrote).toBe(true);
    // One that is open.
    const other = new FakeDocument((text) => browser.emit('console', { text: () => text }));
    await other.evaluate(script);
    other.listeners.clear();
    tabs.push({ frames: () => [other] });
    await prints.arm();
    expect(prints.rewrote).toBe(false);
  });

  it('takes no page’s word for one that went or came (F345)', async () => {
    const [, , last] = documents;
    last?.fire('pagehide', { isTrusted: false });
    last?.listeners.clear();
    documents = documents.slice(0, 2);
    await prints.arm();
    expect(prints.lapsed).toBe(true);
  });

  it('waits a moment for the word of one that just went (F345)', async () => {
    const [, , last] = documents;
    documents = documents.slice(0, 2);
    setTimeout(() => last?.fire('pagehide', PRINT), 100);
    await prints.arm();
    expect(prints.lapsed).toBe(false);
  });

  it('is told of one that listened no more, whose answer is lost as it goes (F345)', async () => {
    const [, frame] = documents;
    const { evaluate } = frame ?? {};
    frame?.listeners.clear();
    Object.assign(frame ?? {}, {
      evaluate: async (given: string) => {
        await evaluate?.(given);
        throw new Error('the frame went');
      },
    });
    await prints.arm();
    documents.slice(1).forEach((gone) => {
      gone.fire('pagehide', PRINT);
    });
    documents = documents.slice(0, 1);
    await prints.arm();
    expect(prints.lapsed).toBe(true);
  });

  it.each([
    ['the blank page of a new tab', 'about:blank', null, false],
    ['a tab a page opened', 'about:blank', {}, true],
    ['a page', 'http://print.localhost/', null, true],
  ])('asks one that never listened before: %s (F345)', async (_what, href, opener, lapsed) => {
    const fresh = new FakeDocument((text) => browser.emit('console', { text: () => text }));
    Object.assign(fresh.world, { location: { href }, opener, parent: fresh.world });
    documents = [...documents, fresh];
    await prints.arm();
    expect(prints.lapsed).toBe(lapsed);
  });

  it('knows its word for one also where the browser took the script too late', () => {
    expect(PrintWatch.tells(`kage-print-${'0'.repeat(24)} here 1 2`)).toBe(true);
    expect(PrintWatch.tells('kage-print-list here')).toBe(false);
  });

  it('counts one that does not answer as unheard for as long, and a tab that went for good (F345)', async () => {
    const [, frame] = documents;
    const { evaluate } = frame ?? {};
    Object.assign(frame ?? {}, { evaluate: () => new Promise<never>(() => undefined) });
    await prints.arm();
    // It is still there, and may answer in another browser (F405).
    expect([prints.lapsed, prints.rewrote]).toEqual([true, false]);
    Object.assign(frame ?? {}, { evaluate });
    await prints.arm();
    expect(prints.lapsed).toBe(false);
    tabWent = true;
    expect(prints.lapsed).toBe(true);
  });

  it.each(['as it is asked', 'as the frame comes', 'as it goes'])(
    'knows a page with a frame nobody hears, %s',
    async (when) => {
      const frame = {
        get location(): object {
          throw new Error('of another origin');
        },
      };
      const [top] = documents;
      Object.assign(top?.world ?? {}, { length: 1, 0: frame });
      await prints.arm();
      // Not isolated: the frame is in the page's own process, and nothing more is listened to.
      expect(prints.deaf).toBe(false);
      expect([...(top?.listeners.keys() ?? [])]).toEqual([
        expect.stringMatching(/^kage-print-[0-9a-f]{24}$/),
        'pageshow',
        'pagehide',
        'keydown',
        'beforeprint',
        'afterprint',
      ]);
      Object.assign(top?.world ?? {}, { crossOriginIsolated: true, length: 0 });
      await top?.evaluate(script);
      Object.assign(top?.world ?? {}, { length: 1 });
      if (when === 'as it is asked') {
        await prints.own();
      } else {
        top?.fire(when === 'as it goes' ? 'pagehide' : 'load', PRINT);
      }
      expect(prints.deaf).toBe(true);
    },
  );

  it('knows a tab that may be another request’s, one that closed meanwhile too', () => {
    expect(prints.strangers).toBe(false);
    foreign = true;
    expect(prints.strangers).toBe(true);
    foreign = false;
    expect(prints.strangers).toBe(true);
  });

  it('is none where the browser does not take note', { timeout: 15_000 }, async () => {
    const taken = browser as unknown as { addInitScript: () => Promise<unknown> };
    const never = () => new Promise(() => undefined);
    for (const [answer, why] of [
      [never, 'no answer within 5000 ms'],
      [() => Promise.reject(new Error('closed')), 'closed'],
    ] as const) {
      taken.addInitScript = answer;
      const listening = browser.listenerCount('console');
      await expect(
        PrintWatch.of(
          browser as unknown as BrowserContext,
          directory,
          () => documents[0] as unknown as Page,
          () => false,
          () => false,
          () => false,
        ),
      ).rejects.toThrow(why);
      expect(browser.listenerCount('console')).toBe(listening);
    }
  });

  it('is there where the browser takes note late', async () => {
    const taken = browser as unknown as { addInitScript: () => Promise<unknown> };
    taken.addInitScript = async () => {
      await new Promise((resolve) => setTimeout(resolve, 1_500));
      return { dispose: () => Promise.resolve() };
    };
    const late = await PrintWatch.of(
      browser as unknown as BrowserContext,
      directory,
      () => documents[0] as unknown as Page,
      () => false,
      () => false,
      () => false,
    );
    late.close();
  });

  it('does not wait for a document that never answers', async () => {
    documents.push(
      Object.assign(new FakeDocument(() => undefined), {
        evaluate: () => new Promise<never>(() => undefined),
      }),
    );
    expect(await prints.arm()).toBe(true);
    // The tab itself: what it printed so far may have no file yet.
    const [top] = documents;
    if (top !== undefined) {
      top.evaluate = () => new Promise<never>(() => undefined);
    }
    expect(prints.deaf).toBe(false);
    await prints.vouch();
    expect(prints.deaf).toBe(true);
  });

  it('counts every print’s file, one that is done at once too, and nothing else', async () => {
    const first = path.join(directory, 'A1B2C3.tmp');
    await writeFile(first, 'x');
    await rename(first, path.join(directory, 'page.pdf'));
    await writeFile(path.join(directory, 'D4E5F6.tmp'), 'x');
    await writeFile(path.join(directory, 'mozilla-temp-1'), 'x');
    await expect.poll(() => prints.files()).toBe(2);
  });

  it('holds a followed file open, whatever lands over it', async () => {
    await writeFile(path.join(directory, 'AAAAAA.tmp'), 'before');
    prints.follow();
    expect(prints.followed()).toEqual([]);
    const temporary = path.join(directory, 'BBBBBB.tmp');
    await writeFile(temporary, 'ours');
    const [file, ...more] = prints.followed();
    expect(more).toEqual([]);
    expect(file?.done()).toBe(false);
    await writeFile(temporary, ', whole', { flag: 'a' });
    await rename(temporary, path.join(directory, 'page.pdf'));
    await writeFile(path.join(directory, 'CCCCCC.tmp'), 'another');
    await rename(path.join(directory, 'CCCCCC.tmp'), path.join(directory, 'page.pdf'));
    expect(file?.done()).toBe(true);
    expect((await file?.read())?.toString()).toBe('ours, whole');
    expect(prints.followed()).toHaveLength(2);
    // What was printed and nobody reads goes.
    await prints.leave();
    expect(await readdir(directory)).toEqual(['AAAAAA.tmp']);
    expect(prints.followed()).toEqual([]);
  });
});
