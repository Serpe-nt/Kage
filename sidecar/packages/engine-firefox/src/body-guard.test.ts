import { silentLog } from '@kage/engine-core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { BodyGuard, memoryOf } from './body-guard.js';

const LIMITS = { base: 1000, each: 10, most: 300 };

function guarded(limits = LIMITS) {
  const state = { memory: 5000 as number | null };
  const warn = vi.fn();
  let died: () => void = () => undefined;
  const kill = vi.fn(() => new Promise<void>((resolve) => (died = resolve)));
  const guard = new BodyGuard({
    process: { pid: 7, kill },
    personaId: 'p1',
    log: { ...silentLog, warn },
    limits,
    memory: () => state.memory,
  });
  /** A body under way, and what ends it. */
  const body = (weight: number) => {
    let end: () => void = () => undefined;
    const done = guard.during(weight, () => new Promise<void>((resolve) => (end = resolve)));
    return async () => {
      end();
      await done;
    };
  };
  return {
    state,
    warn,
    kill,
    guard,
    body,
    died: () => {
      died();
    },
  };
}

describe('the memory a browser takes for a body', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('may be what the body needs', async () => {
    const { state, kill, guard, body } = guarded();
    const end = body(100);
    state.memory = 5000 + 1000 + 10 * 100;
    vi.advanceTimersByTime(200);
    await end();
    expect(kill).not.toHaveBeenCalled();
    await guard.gone();
  });

  it('ends the browser, once, where it is more, and its process is waited for', async () => {
    const { state, kill, warn, guard, body, died } = guarded();
    const end = body(100);
    state.memory = 7001;
    vi.advanceTimersByTime(200);
    expect(kill).toHaveBeenCalledTimes(1);
    expect(warn).toHaveBeenCalledWith(
      { persona_id: 'p1', bytes: 2001, asked_bytes: 100 },
      expect.stringContaining('the browser is ended'),
    );
    await end();
    const gone = vi.fn();
    void guard.gone().then(gone);
    await vi.advanceTimersByTimeAsync(10);
    expect(gone).not.toHaveBeenCalled();
    died();
    await vi.advanceTimersByTimeAsync(0);
    expect(gone).toHaveBeenCalled();
  });

  it('is that of all bodies under way, and counted anew once there is none', async () => {
    const { state, kill, body } = guarded();
    const first = body(100);
    const second = body(200);
    await first();
    state.memory = 5000 + 1000 + 10 * 300;
    vi.advanceTimersByTime(100);
    expect(kill).not.toHaveBeenCalled();
    await second();
    // What it has then is where the next one begins.
    const third = body(0);
    state.memory += 1000;
    vi.advanceTimersByTime(100);
    expect(kill).not.toHaveBeenCalled();
    state.memory += 1;
    vi.advanceTimersByTime(100);
    expect(kill).toHaveBeenCalledTimes(1);
    await third();
  });

  it('does not grow with every body of a row that never ends', async () => {
    const { state, kill, body } = guarded();
    let last = body(100);
    for (let nth = 0; nth < 50; nth += 1) {
      const next = body(100);
      await last();
      last = next;
    }
    state.memory = 5000 + 1000 + 10 * 300;
    vi.advanceTimersByTime(100);
    expect(kill).not.toHaveBeenCalled();
    state.memory += 1;
    vi.advanceTimersByTime(100);
    expect(kill).toHaveBeenCalledTimes(1);
    await last();
  });

  it('is not watched while no body is asked for, nor where the host does not tell', async () => {
    const { state, kill, guard, body } = guarded();
    await expect(guard.during(1, () => Promise.reject(new Error('gone')))).rejects.toThrow('gone');
    state.memory = 90_000;
    vi.advanceTimersByTime(200);
    state.memory = null;
    const end = body(1);
    vi.advanceTimersByTime(200);
    await end();
    expect(kill).not.toHaveBeenCalled();
  });

  it('is read of the process, and unknown of one that is gone', () => {
    expect(memoryOf(process.pid)).toBeGreaterThan(10_000_000);
    expect(memoryOf(2 ** 30)).toBeNull();
  });
});
