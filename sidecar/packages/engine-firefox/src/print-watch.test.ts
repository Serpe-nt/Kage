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
  let prints: PrintWatch;
  let script = '';
  let foreign = false;

  beforeEach(async () => {
    directory = await mkdtemp(path.join(tmpdir(), 'kage-print-watch-'));
    const say = (text: string) => browser.emit('console', { text: () => text });
    const top = new FakeDocument(say);
    const frame = new FakeDocument(say, top);
    documents = [top, frame, new FakeDocument(say, frame)];
    const tab = { frames: () => documents };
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
      pages: () => [tab],
    });
    foreign = false;
    prints = await PrintWatch.of(
      browser as unknown as BrowserContext,
      directory,
      () => documents[0] as unknown as Page,
      () => foreign,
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
      expect([...(top?.listeners.keys() ?? [])]).toEqual(['keydown', 'beforeprint', 'afterprint']);
      Object.assign(top?.world ?? {}, { crossOriginIsolated: true, length: 0 });
      await top?.evaluate(script);
      Object.assign(top?.world ?? {}, { length: 1 });
      if (when === 'as it is asked') {
        await prints.own();
      } else {
        top?.fire(when === 'as it goes' ? 'pagehide' : 'load', {});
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
