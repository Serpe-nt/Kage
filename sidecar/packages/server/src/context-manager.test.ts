import type { OpenContextRequest } from '@kage/contract';
import { EngineError, silentLog } from '@kage/engine-core';
import { describe, expect, it, vi } from 'vitest';

import { ContextManager, type CloseReason } from './context-manager.js';
import { createFakeEngine, exampleOf, type FakeContext } from './testing/fake-engine.js';

function setup(
  limits: {
    maxContexts?: number;
    idleMs?: number;
    maxPagesPerBrowser?: number;
    closeBoundMs?: number;
  } = {},
  proxyAddresses?: (server: string) => Promise<readonly string[]>,
) {
  const engine = createFakeEngine();
  const clock = { now: 0 };
  const events: string[] = [];
  const manager = new ContextManager(
    engine,
    {
      maxContexts: limits.maxContexts ?? 2,
      idleMs: limits.idleMs ?? 1000,
      maxPagesPerBrowser: limits.maxPagesPerBrowser ?? 100,
      ...(limits.closeBoundMs === undefined ? {} : { closeBoundMs: limits.closeBoundMs }),
    },
    {
      opened: (result) => events.push(`opened:${result}`),
      closed: (reason: CloseReason) => events.push(`closed:${reason}`),
      recycled: () => events.push('recycled'),
    },
    silentLog,
    () => clock.now,
    proxyAddresses,
  );
  return { engine, clock, events, manager };
}

const request = (persona = 1): OpenContextRequest => ({
  ...exampleOf<OpenContextRequest>('OpenContextRequest'),
  persona_id: `0199c1f2-6b7a-7c3e-9d41-00000000000${persona}`,
});

const WORN = 'a print’s file has not come';

/** The browser of that number, in the order they were started. */
function browser(engine: { contexts: FakeContext[] }, index: number): FakeContext {
  const found = engine.contexts[index];
  if (found === undefined) {
    throw new Error(`no browser ${index} was started`);
  }
  return found;
}

describe('ContextManager', () => {
  it('starts one browser when two opens for a persona arrive together', async () => {
    const { engine, manager, events } = setup();
    let release: () => void = () => undefined;
    engine.beforeOpen = () => new Promise((resolve) => (release = resolve));
    const first = manager.open(request());
    const second = manager.open(request());
    expect(manager.count).toBe(1);
    await new Promise((resolve) => setTimeout(resolve, 10));
    release();
    const [a, b] = await Promise.all([first, second]);
    expect(a.managed.id).toBe(b.managed.id);
    expect([a.reused, b.reused]).toEqual([false, true]);
    expect(engine.contexts).toHaveLength(1);
    expect(events).toEqual(['opened:opened', 'opened:reused']);
  });

  it('counts a context that is still opening toward the cap', async () => {
    const { engine, manager } = setup({ maxContexts: 1 });
    let release: () => void = () => undefined;
    engine.beforeOpen = () => new Promise((resolve) => (release = resolve));
    const first = manager.open(request(1));
    await expect(manager.open(request(2))).rejects.toMatchObject({ code: 'context_limit' });
    release();
    await first;
  });

  it('frees the slot when an open fails, and lets the waiting open try itself', async () => {
    const { engine, manager, events } = setup({ maxContexts: 1 });
    let fail: (error: Error) => void = () => undefined;
    engine.beforeOpen = () => new Promise((_resolve, reject) => (fail = reject));
    const first = manager.open(request());
    const second = manager.open(request());
    await new Promise((resolve) => setTimeout(resolve, 10));
    engine.beforeOpen = () => Promise.resolve();
    fail(new EngineError('browser_launch_failed', 'no display'));
    await expect(first).rejects.toMatchObject({ code: 'browser_launch_failed' });
    await expect(second).resolves.toMatchObject({ reused: false });
    expect(manager.count).toBe(1);
    expect(events).toEqual(['opened:failed', 'opened:opened']);
  });

  it('lets one of the opens that waited for a failed one start the next browser, and the others wait for it (the fourth review of #116)', async () => {
    const { engine, manager, events } = setup();
    const started: { open: () => void; fail: (error: Error) => void }[] = [];
    engine.beforeOpen = () =>
      new Promise((open, fail) => {
        started.push({ open, fail });
      });
    const first = manager.open(request());
    const second = manager.open(request());
    const third = manager.open(request());
    started[0]?.fail(new EngineError('browser_launch_failed', 'no display'));
    await expect(first).rejects.toMatchObject({ code: 'browser_launch_failed' });
    await new Promise((resolve) => setTimeout(resolve, 10));
    // One profile, one browser.
    expect(started).toHaveLength(2);
    started[1]?.open();
    await expect(second).resolves.toMatchObject({ reused: false });
    await expect(third).resolves.toMatchObject({
      reused: true,
      managed: { id: (await second).managed.id },
    });
    expect(engine.contexts).toHaveLength(1);
    expect(manager.count).toBe(1);
    expect(events).toEqual(['opened:failed', 'opened:opened', 'opened:reused']);
  });

  it('treats the same request with its keys in another order as the same request', async () => {
    const { manager } = setup();
    const original = request();
    const { managed } = await manager.open(original);
    const reordered = Object.fromEntries(Object.entries(original).reverse()) as OpenContextRequest;
    await expect(manager.open(reordered)).resolves.toMatchObject({
      reused: true,
      managed: { id: managed.id },
    });
    await expect(
      manager.open({ ...original, languages: [...original.languages].reverse() }),
    ).rejects.toMatchObject({ code: 'context_conflict' });
  });

  it('keeps a context whose operation fails with a contract error and closes one that fails otherwise', async () => {
    const { engine, manager, events } = setup();
    const { managed } = await manager.open(request());
    await expect(
      manager.run(managed.id, 'reads', () =>
        Promise.reject(new EngineError('invalid_request', 'no')),
      ),
    ).rejects.toMatchObject({ code: 'invalid_request' });
    expect(manager.count).toBe(1);
    await expect(
      manager.run(managed.id, 'reads', () => Promise.reject(new Error('crash'))),
    ).rejects.toThrow('crash');
    expect(manager.count).toBe(0);
    expect(engine.contexts[0]?.closes).toBe(1);
    expect(events.at(-1)).toBe('closed:failed');
  });

  for (const [why, limits, use] of [
    [
      'its engine says is worn',
      {},
      (context: FakeContext) => {
        context.worn = WORN;
      },
    ],
    ['that ran its navigations', { maxPagesPerBrowser: 1 }, () => undefined],
  ] as const) {
    it(`replaces a browser ${why} as its context is opened, so that the cookies go into the one that navigates (the fourth review of #116)`, async () => {
      const { engine, manager, events, clock } = setup(limits);
      const { managed } = await manager.open(request());
      const { id } = managed;
      const old = browser(engine, 0);
      await manager.run(id, 'loads', () => Promise.resolve());
      use(old);
      // What the page left is still read from the browser it ran in.
      await manager.run(id, 'reads', (context) => {
        expect(context).toBe(old);
        return Promise.resolve();
      });
      clock.now = 500;
      // Kage's next request: open, the cookies of its http path, the page.
      const next = await manager.open(request());
      expect(next.reused).toBe(false);
      expect(next.managed.id).toBe(id);
      expect(next.managed.openedAt).toEqual(new Date(500));
      expect(old.closes).toBe(1);
      const seen: unknown[] = [];
      for (const operation of ['sets', 'loads'] as const) {
        await manager.run(id, operation, (context) => {
          seen.push(context);
          return Promise.resolve();
        });
      }
      expect(seen[0]).toBe(browser(engine, 1));
      expect(seen[1]).toBe(browser(engine, 1));
      expect(engine.contexts).toHaveLength(2);
      expect(browser(engine, 1).request).toEqual(old.request);
      expect(manager.count).toBe(1);
      expect(events).toEqual(['opened:opened', 'recycled', 'opened:opened']);
    });
  }

  it('replaces a browser that wore out under the operation its open met as soon as that ended, and is busy until then (the fourth review of #116)', async () => {
    const { engine, manager, events } = setup();
    const { managed } = await manager.open(request());
    const { id } = managed;
    let finish: () => void = () => undefined;
    const running = manager.run(
      id,
      'loads',
      () => new Promise<void>((resolve) => (finish = resolve)),
    );
    // The browser is the operation's: it is not replaced under it.
    await expect(manager.open(request())).resolves.toMatchObject({ reused: true });
    expect(browser(engine, 0).closes).toBe(0);
    let start: () => void = () => undefined;
    engine.beforeOpen = () => new Promise((resolve) => (start = resolve));
    browser(engine, 0).worn = WORN;
    finish();
    await running;
    // Kage waits for a context to run nothing with a probe that reads, and
    // asks once more for the cookies: both find it busy until the new
    // browser is there.
    for (const use of ['reads', 'sets', 'loads'] as const) {
      await expect(manager.run(id, use, () => Promise.resolve())).rejects.toMatchObject({
        code: 'context_busy',
      });
    }
    const beside = manager.open(request());
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(manager.count).toBe(1);
    start();
    await expect(beside).resolves.toMatchObject({ reused: true, managed: { id } });
    for (const use of ['reads', 'sets', 'loads'] as const) {
      await manager.run(id, use, (context) => {
        expect(context).toBe(browser(engine, 1));
        return Promise.resolve();
      });
    }
    expect(engine.contexts).toHaveLength(2);
    expect(events).toEqual(['opened:opened', 'opened:reused', 'recycled', 'opened:reused']);
  });

  /** A manager for whom the proxy's name has the addresses set last. */
  const movable = (first: readonly string[]) => {
    const name = { has: first };
    return { name, ...setup({}, () => Promise.resolve(name.has)) };
  };

  it('replaces a browser as its context is opened once its proxy has another address (F560)', async () => {
    const { engine, manager, events, name } = movable(['172.18.0.4']);
    const { managed } = await manager.open(request());
    await expect(manager.open(request())).resolves.toMatchObject({ reused: true });
    // A server that was killed is there again, at another address.
    name.has = ['172.18.0.5'];
    await expect(manager.open(request())).resolves.toMatchObject({
      reused: false,
      managed: { id: managed.id },
    });
    expect(browser(engine, 0).closes).toBe(1);
    // Once: the new browser is used, and kept at the next open.
    await manager.run(managed.id, 'loads', (context) => {
      expect(context).toBe(browser(engine, 1));
      return Promise.resolve();
    });
    await expect(manager.open(request())).resolves.toMatchObject({ reused: true });
    expect(engine.contexts).toHaveLength(2);
    expect(events).toEqual([
      'opened:opened',
      'opened:reused',
      'recycled',
      'opened:opened',
      'opened:reused',
    ]);
  });

  it('keeps a browser whose proxy still has one of its addresses, or none that is known (F560)', async () => {
    const { engine, manager, name } = movable(['172.18.0.4', 'fd00::4']);
    await manager.open(request());
    for (const has of [['172.18.0.9', 'fd00::4'], [], ['172.18.0.4']]) {
      name.has = has;
      await expect(manager.open(request())).resolves.toMatchObject({ reused: true });
    }
    expect(engine.contexts).toHaveLength(1);
    // Nor one that was started while nobody knew them: the first that are
    // known are what the next are compared with.
    name.has = [];
    await manager.open(request(2));
    name.has = ['172.18.0.5'];
    await expect(manager.open(request(2))).resolves.toMatchObject({ reused: true });
    expect(engine.contexts).toHaveLength(2);
    name.has = ['172.18.0.6'];
    await expect(manager.open(request(2))).resolves.toMatchObject({ reused: false });
    expect(engine.contexts).toHaveLength(3);
  });

  it('forgets no address of a proxy over a lookup that finds nothing (F560)', async () => {
    const { engine, manager, name } = movable(['172.18.0.4']);
    await manager.open(request());
    // Replaced for another reason while nobody knows where the proxy is.
    name.has = [];
    browser(engine, 0).worn = WORN;
    await expect(manager.open(request())).resolves.toMatchObject({ reused: false });
    name.has = ['172.18.0.5'];
    await expect(manager.open(request())).resolves.toMatchObject({ reused: false });
    expect(engine.contexts).toHaveLength(3);
  });

  it('replaces a browser that an operation still runs on once that ended, when its proxy has moved (F560)', async () => {
    const { engine, manager, name } = movable(['172.18.0.4']);
    const { managed } = await manager.open(request());
    let finish: () => void = () => undefined;
    const running = manager.run(
      managed.id,
      'loads',
      () => new Promise<void>((resolve) => (finish = resolve)),
    );
    name.has = ['172.18.0.5'];
    await expect(manager.open(request())).resolves.toMatchObject({ reused: true });
    expect(browser(engine, 0).closes).toBe(0);
    finish();
    await running;
    // Whoever waits for the context asks again once the new one is there.
    await manager.open(request());
    await manager.run(managed.id, 'loads', (context) => {
      expect(context).toBe(browser(engine, 1));
      return Promise.resolve();
    });
    expect(engine.contexts).toHaveLength(2);
  });

  it('refuses what would use a worn browser without opening its context again, and takes none of a page’s time to replace it (the fourth review of #116)', async () => {
    const { engine, manager } = setup();
    const { managed } = await manager.open(request());
    const { id } = managed;
    browser(engine, 0).worn = WORN;
    let start: () => void = () => undefined;
    engine.beforeOpen = () => new Promise((resolve) => (start = resolve));
    let ran = 0;
    const operation = () => {
      ran += 1;
      return Promise.resolve();
    };
    await manager.run(id, 'reads', operation);
    expect(ran).toBe(1);
    // Refused at once, though the new browser never started yet.
    await expect(manager.run(id, 'sets', operation, 50)).rejects.toMatchObject({
      code: 'context_busy',
    });
    await expect(manager.run(id, 'loads', operation, 50)).rejects.toMatchObject({
      code: 'context_busy',
    });
    expect(ran).toBe(1);
    await new Promise((resolve) => setTimeout(resolve, 10));
    start();
    await new Promise((resolve) => setTimeout(resolve, 10));
    await manager.run(id, 'loads', (context) => {
      expect(context).toBe(browser(engine, 1));
      return Promise.resolve();
    });
    expect(engine.contexts).toHaveLength(2);
  });

  it('closes a context whose browser could not be replaced, and waits for a replacement before it shuts down (the fourth review of #116)', async () => {
    const { engine, manager, events } = setup();
    await manager.open(request());
    browser(engine, 0).worn = WORN;
    engine.beforeOpen = () =>
      Promise.reject(new EngineError('browser_launch_failed', 'no display'));
    await expect(manager.open(request())).rejects.toMatchObject({ code: 'browser_launch_failed' });
    expect(manager.count).toBe(0);
    expect(browser(engine, 0).closes).toBe(1);
    expect(events).toEqual(['opened:opened', 'closed:failed', 'opened:failed']);

    engine.beforeOpen = () => Promise.resolve();
    const { managed } = await manager.open(request());
    browser(engine, 1).worn = WORN;
    let start: () => void = () => undefined;
    engine.beforeOpen = () => new Promise((resolve) => (start = resolve));
    await expect(manager.run(managed.id, 'loads', () => Promise.resolve())).rejects.toMatchObject({
      code: 'context_busy',
    });
    const closing = manager.closeAll();
    await new Promise((resolve) => setTimeout(resolve, 10));
    start();
    await closing;
    expect(engine.contexts.map((context) => context.closes)).toEqual([1, 1, 1]);
  });

  it('gives up on a worn browser that does not close, and opens no other on its profile until it ended (the third review of #116)', async () => {
    const { engine, manager, events, clock } = setup({ closeBoundMs: 20 });
    const { managed } = await manager.open(request());
    const worn = browser(engine, 0);
    let end: () => void = () => undefined;
    worn.worn = WORN;
    worn.close = () => {
      worn.closes += 1;
      return new Promise((resolve) => (end = resolve));
    };
    // Refused as busy, which costs Kage's request no attempt (F266).
    await expect(manager.open(request())).rejects.toMatchObject({ code: 'context_busy' });
    expect(worn.closes).toBe(1);
    // And counted as refused, not as failed (F556).
    expect(events).toEqual(['opened:opened', 'closed:failed', 'opened:refused']);
    // Its profile is still its own: no browser is started on it.
    await expect(manager.open(request())).rejects.toMatchObject({ code: 'context_busy' });
    expect(events.slice(3)).toEqual(['opened:refused']);
    expect(engine.contexts).toHaveLength(1);
    // Another persona's is.
    await expect(manager.open(request(2))).resolves.toMatchObject({ reused: false });
    clock.now += 60_000;
    expect(manager.stalled()).toContain(`the browser of context ${managed.id} has not ended`);
    end();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(manager.stalled()).toBeNull();
    await expect(manager.open(request())).resolves.toMatchObject({ reused: false });
    expect(engine.contexts).toHaveLength(3);
  });

  it('answers a failed operation and a close that was asked for once the browser had its time to close (the fourth review of #116)', async () => {
    const { engine, manager } = setup({ closeBoundMs: 20 });
    const ends: (() => void)[] = [];
    const stuck = async (persona: number) => {
      const { managed } = await manager.open(request(persona));
      const open = browser(engine, engine.contexts.length - 1);
      open.close = () => new Promise((resolve) => ends.push(resolve));
      return managed.id;
    };
    const failed = await stuck(1);
    await expect(
      manager.run(failed, 'loads', () => Promise.reject(new Error('crash'))),
    ).rejects.toThrow('crash');
    const asked = await stuck(2);
    // "Closed" would say that the profile is flushed.
    await expect(manager.close(asked)).rejects.toMatchObject({ code: 'internal' });
    await expect(manager.close(asked)).rejects.toMatchObject({ code: 'context_not_found' });
    expect(ends).toHaveLength(2);
    ends.forEach((end) => {
      end();
    });
  });

  it('opens a persona’s context only once the browser it had before closed (the third review of #116)', async () => {
    const { engine, manager } = setup({ closeBoundMs: 30 });
    const { managed } = await manager.open(request());
    const [first] = engine.contexts;
    let end: () => void = () => undefined;
    if (first !== undefined) {
      first.close = () => new Promise((resolve) => (end = resolve));
    }
    const closing = manager.close(managed.id);
    const reopened = manager.open(request());
    const beside = manager.open(request());
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(engine.contexts).toHaveLength(1);
    end();
    await closing;
    await expect(reopened).resolves.toMatchObject({ reused: false });
    await expect(beside).resolves.toMatchObject({ reused: true });
    expect(engine.contexts).toHaveLength(2);
  });

  it('waits anew at every open for the browser that still closes, and refuses it as busy (F266)', async () => {
    vi.useFakeTimers();
    try {
      const { engine, manager } = setup({ closeBoundMs: 1000 });
      const { managed } = await manager.open(request());
      let end: () => void = () => undefined;
      browser(engine, 0).close = () => new Promise((resolve) => (end = resolve));
      const closed = expect(manager.close(managed.id)).rejects.toMatchObject({ code: 'internal' });
      await vi.advanceTimersByTimeAsync(1000);
      await closed;
      // The bound of the close itself passed: an open is given its own.
      const refused = expect(manager.open(request())).rejects.toMatchObject({
        code: 'context_busy',
      });
      await vi.advanceTimersByTimeAsync(1000);
      await refused;
      const reopened = manager.open(request());
      await vi.advanceTimersByTimeAsync(999);
      expect(engine.contexts).toHaveLength(1);
      end();
      await expect(reopened).resolves.toMatchObject({ reused: false });
      expect(engine.contexts).toHaveLength(2);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('replaces the browser of a page that always swallows the print once per operation (the third review of #116)', async () => {
    const { engine, manager, events } = setup();
    const { managed } = await manager.open(request());
    for (let operation = 0; operation < 3; operation += 1) {
      await manager.open(request());
      await manager.run(managed.id, 'loads', () => {
        const open = engine.contexts.at(-1);
        if (open !== undefined) {
          // Its print ended without a file.
          open.worn = 'a print’s file has not come';
        }
        return Promise.resolve();
      });
    }
    expect(engine.contexts).toHaveLength(3);
    expect(events.filter((event) => event === 'recycled')).toHaveLength(2);
  });

  it('survives a context that fails to close', async () => {
    const { engine, manager } = setup();
    const { managed } = await manager.open(request());
    const [context] = engine.contexts;
    if (context !== undefined) {
      context.close = () => Promise.reject(new Error('already gone'));
    }
    await expect(manager.close(managed.id)).resolves.toBeUndefined();
    expect(manager.count).toBe(0);
  });

  it('does not close a context that is in use, however long it runs', async () => {
    const { manager, clock } = setup({ idleMs: 1000 });
    const { managed } = await manager.open(request());
    let finish: () => void = () => undefined;
    const running = manager.run(
      managed.id,
      'loads',
      () => new Promise<void>((resolve) => (finish = resolve)),
    );
    clock.now += 60_000;
    expect(await manager.sweep()).toBe(0);
    finish();
    await running;
    // Idleness counts from the end of the operation.
    clock.now += 999;
    expect(await manager.sweep()).toBe(0);
    clock.now += 1;
    expect(await manager.sweep()).toBe(1);
  });

  it('sweeps on a timer once started, and stops when everything is closed', async () => {
    vi.useFakeTimers();
    try {
      const { manager, clock, events } = setup({ idleMs: 4000 });
      manager.start();
      manager.start();
      await manager.open(request());
      clock.now += 5000;
      await vi.advanceTimersByTimeAsync(1000);
      expect(events).toContain('closed:idle');
      await manager.open(request());
      await manager.closeAll();
      expect(events.at(-1)).toBe('closed:shutdown');
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('waits for an open in flight before it shuts down', async () => {
    const { engine, manager } = setup();
    let release: () => void = () => undefined;
    engine.beforeOpen = () => new Promise((resolve) => (release = resolve));
    const opening = manager.open(request());
    const closing = manager.closeAll();
    release();
    await opening;
    await closing;
    expect(engine.contexts[0]?.closes).toBe(1);
  });

  it('ends what runs on a context with its browser for a caller that stops, and for no other', async () => {
    const { engine, manager } = setup();
    const { managed } = await manager.open(request());
    const visited = browser(engine, 0);
    let end: () => void = () => undefined;
    const close = visited.close.bind(visited);
    visited.close = async () => {
      await close();
      end();
    };
    const visit = manager.run(
      managed.id,
      'loads',
      () => new Promise<void>((resolve) => (end = resolve)),
    );
    await expect(manager.close(managed.id)).rejects.toMatchObject({ code: 'context_busy' });
    expect(visited.closes).toBe(0);
    await manager.close(managed.id, true);
    await visit;
    expect(visited.closes).toBe(1);
    expect(manager.count).toBe(0);
    await expect(manager.close(managed.id, true)).rejects.toMatchObject({
      code: 'context_not_found',
    });
  });

  it('closes a context an operation runs on, and one while another still opens, when it shuts down (F515)', async () => {
    const { engine, manager } = setup();
    const { managed } = await manager.open(request());
    const visited = browser(engine, 0);
    let end: () => void = () => undefined;
    const close = visited.close.bind(visited);
    // What runs on a browser ends with it.
    visited.close = async () => {
      await close();
      end();
    };
    const visit = manager.run(
      managed.id,
      'loads',
      () => new Promise<void>((resolve) => (end = resolve)),
    );
    let release: () => void = () => undefined;
    engine.beforeOpen = () => new Promise((resolve) => (release = resolve));
    const opening = manager.open(request(2));
    const closing = manager.closeAll();
    await visit;
    expect(engine.contexts.map((context) => context.closes)).toEqual([1]);
    release();
    await Promise.all([opening, closing]);
    expect(engine.contexts.map((context) => context.closes)).toEqual([1, 1]);
    expect(manager.count).toBe(0);
  });
});
