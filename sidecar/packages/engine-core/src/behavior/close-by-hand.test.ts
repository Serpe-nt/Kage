import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { SeededRandom } from '../seeded-random.js';
import { closeByHand, type Closer, type InTheWay } from './close-by-hand.js';

describe('closing something of the browser’s own by hand', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  /** A message in front of a page, closed by its key, and what was done to it. */
  const scene = (change: Partial<InTheWay> = {}, closer: Partial<Closer> = {}) => {
    const began = Date.now();
    const done: string[] = [];
    const now = { shown: true };
    const note = (what: string) => {
      done.push(`${String(Date.now() - began)} ${what}`);
    };
    const closing = closeByHand(
      {
        drawLook: () => 900,
        random: () => new SeededRandom('ab'.repeat(32), 'closing'),
        hold: () => 80,
        device: () =>
          Promise.resolve({
            keyDown: (key) => {
              note(`down ${key}`);
              now.shown = false;
              return Promise.resolve();
            },
            keyUp: (key) => {
              note(`up ${key}`);
              return Promise.resolve();
            },
            flush: () => Promise.resolve(),
          }),
        going: () => undefined,
        inFront: () => Promise.resolve(!now.shown),
        ...closer,
      },
      { shown: () => Promise.resolve(now.shown), key: 'Enter', ...change },
    );
    return { closing, done, now, note };
  };

  it('looks at it for the drawn moment, presses the key and says that it is gone', async () => {
    const { closing, done } = scene();
    await vi.runAllTimersAsync();
    expect(await closing).toBe(true);
    expect(done).toHaveLength(2);
    expect(done[0]).toBe('900 down Enter');
    // Held for the persona's own time.
    expect(done[1]).toMatch(/^(9[3-9]\d|10[0-4]\d) up Enter$/);
  });

  it('presses nothing where it is not there, went meanwhile or its work is over', async () => {
    const none = scene({ shown: () => Promise.resolve(false) });
    expect(await none.closing).toBe(false);
    const goes = scene();
    setTimeout(() => {
      goes.now.shown = false;
    }, 500);
    await vi.runAllTimersAsync();
    expect(await goes.closing).toBe(true);
    const over = scene(
      {},
      {
        going: () => {
          throw new Error('over');
        },
      },
    );
    const failed = expect(over.closing).rejects.toThrow('over');
    await vi.runAllTimersAsync();
    await failed;
    expect([none.done, goes.done, over.done]).toEqual([[], [], []]);
  });

  it('has it given the keys right before the key, and presses nothing where it does not get them', async () => {
    const asked: string[] = [];
    const ready = (has: boolean) => () => {
      asked.push('ready');
      return Promise.resolve(has);
    };
    const gets = scene({ ready: ready(true), key: 'Escape' });
    await vi.runAllTimersAsync();
    expect(await gets.closing).toBe(true);
    expect(gets.done[0]).toBe('900 down Escape');
    const refused = scene({ ready: ready(false) });
    await vi.runAllTimersAsync();
    expect(await refused.closing).toBe(false);
    expect(refused.done).toEqual([]);
    expect(asked).toEqual(['ready', 'ready']);
  });

  it('says so where it stays, though the page counts as in front', async () => {
    const { closing, done } = scene(
      { shown: () => Promise.resolve(true) },
      { inFront: () => Promise.resolve(true) },
    );
    await vi.runAllTimersAsync();
    expect(await closing).toBe(false);
    expect(done).toHaveLength(2);
  });
});
