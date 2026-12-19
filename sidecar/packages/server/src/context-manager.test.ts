import type { OpenContextRequest } from '@kage/contract';
import { EngineError, silentLog } from '@kage/engine-core';
import { describe, expect, it, vi } from 'vitest';

import { ContextManager, type CloseReason } from './context-manager.js';
import { createFakeEngine, exampleOf } from './testing/fake-engine.js';

function setup(
  limits: {
    maxContexts?: number;
    idleMs?: number;
    maxPagesPerBrowser?: number;
    closeBoundMs?: number;
  } = {},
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
  );
  return { engine, clock, events, manager };
}

const request = (persona = 1): OpenContextRequest => ({
  ...exampleOf<OpenContextRequest>('OpenContextRequest'),
  persona_id: `0199c1f2-6b7a-7c3e-9d41-00000000000${persona}`,
});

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
      manager.run(managed.id, false, () =>
        Promise.reject(new EngineError('invalid_request', 'no')),
      ),
    ).rejects.toMatchObject({ code: 'invalid_request' });
    expect(manager.count).toBe(1);
    await expect(
      manager.run(managed.id, false, () => Promise.reject(new Error('crash'))),
    ).rejects.toThrow('crash');
    expect(manager.count).toBe(0);
    expect(engine.contexts[0]?.closes).toBe(1);
    expect(events.at(-1)).toBe('closed:failed');
  });

  it('replaces a browser its engine says is worn before the next operation, with the same profile and id (the second review of #116)', async () => {
    const { engine, manager, events } = setup();
    const { managed } = await manager.open(request());
    const [worn] = engine.contexts;
    if (worn !== undefined) {
      worn.worn = 'a print’s file never came';
    }
    // What reads the open page or the cookies loads nothing: the browser stays.
    await manager.run(managed.id, false, (context) => {
      expect(context).toBe(worn);
      return Promise.resolve();
    });
    await manager.run(managed.id, true, (context) => {
      expect(context).not.toBe(worn);
      expect(worn?.closes).toBe(1);
      return Promise.resolve();
    });
    await manager.run(managed.id, true, () => Promise.resolve());
    expect(engine.contexts).toHaveLength(2);
    expect(engine.contexts[1]?.request).toEqual(worn?.request);
    expect(events).toEqual(['opened:opened', 'recycled']);
  });

  it('gives up on a worn browser that does not close, and opens no other on its profile until it ended (the third review of #116)', async () => {
    const { engine, manager, events, clock } = setup({ closeBoundMs: 20 });
    const { managed } = await manager.open(request());
    const [worn] = engine.contexts;
    let end: () => void = () => undefined;
    if (worn !== undefined) {
      worn.worn = 'a print’s file has not come';
      worn.close = () => {
        worn.closes += 1;
        return new Promise((resolve) => (end = resolve));
      };
    }
    let ran = false;
    await expect(
      manager.run(managed.id, true, () => {
        ran = true;
        return Promise.resolve();
      }),
    ).rejects.toMatchObject({ code: 'internal' });
    expect(ran).toBe(false);
    expect(worn?.closes).toBe(1);
    expect(events.at(-1)).toBe('closed:failed');
    // Its profile is still its own: no browser is started on it.
    await expect(manager.open(request())).rejects.toMatchObject({ code: 'internal' });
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
    // A close that is asked for is answered once the browser ended, however
    // long that takes.
    const [, second] = engine.contexts;
    if (second !== undefined) {
      second.close = () => new Promise((resolve) => (end = resolve));
    }
    let closed = false;
    const slow = manager.close((await reopened).managed.id).then(() => {
      closed = true;
    });
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(closed).toBe(false);
    end();
    await slow;
  });

  it('replaces the browser of a page that always swallows the print once per operation (the third review of #116)', async () => {
    const { engine, manager, events } = setup();
    const { managed } = await manager.open(request());
    for (let operation = 0; operation < 3; operation += 1) {
      await manager.run(managed.id, true, () => {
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
      true,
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
});
