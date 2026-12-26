import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { Turns } from './turns.js';

const never = new AbortController().signal;

/** Asks for turns and notes which of them began. */
function asking(turns: Turns) {
  const began: string[] = [];
  const back = new Map<string, () => void>();
  const ask = (name: string, weight: number, signal = never) =>
    turns.take(weight, signal).then((giveBack) => {
      began.push(giveBack === null ? `${name} gave up` : name);
      if (giveBack !== null) {
        back.set(name, giveBack);
      }
    });
  return { began, ask, giveBack: (name: string) => back.get(name)?.() };
}

const settle = () => vi.advanceTimersByTimeAsync(0);

describe('turns', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('go on side by side up to the limit, in the order they were asked for', async () => {
    const { began, ask, giveBack } = asking(new Turns(10, 1000));
    void ask('a', 6);
    void ask('b', 4);
    void ask('c', 7);
    // Lighter, and room for it: it still waits for the one before it.
    void ask('d', 1);
    await settle();
    expect(began).toEqual(['a', 'b']);
    giveBack('b');
    await settle();
    expect(began).toEqual(['a', 'b']);
    giveBack('a');
    await settle();
    expect(began).toEqual(['a', 'b', 'c', 'd']);
  });

  it('of more than the limit go alone', async () => {
    const { began, ask, giveBack } = asking(new Turns(10, 1000));
    void ask('light', 1);
    void ask('heavy', 99);
    void ask('after', 1);
    await settle();
    expect(began).toEqual(['light']);
    giveBack('light');
    await settle();
    expect(began).toEqual(['light', 'heavy']);
    giveBack('heavy');
    await settle();
    expect(began).toEqual(['light', 'heavy', 'after']);
  });

  it('are given back once, however often they are', async () => {
    const { began, ask, giveBack } = asking(new Turns(10, 1000));
    void ask('a', 5);
    void ask('b', 5);
    void ask('c', 5);
    void ask('d', 5);
    await settle();
    giveBack('a');
    giveBack('a');
    await settle();
    expect(began).toEqual(['a', 'b', 'c']);
  });

  it('are given back after the longest time one is held, though its work never ends', async () => {
    const { began, ask } = asking(new Turns(10, 1000));
    void ask('stuck', 10);
    void ask('next', 10);
    await vi.advanceTimersByTimeAsync(999);
    expect(began).toEqual(['stuck']);
    await vi.advanceTimersByTimeAsync(1);
    expect(began).toEqual(['stuck', 'next']);
  });

  it('are not waited for once nobody wants them, and keep nobody behind them waiting', async () => {
    const { began, ask } = asking(new Turns(10, 1000));
    const gone = new AbortController();
    void ask('a', 6);
    void ask('b', 9, gone.signal);
    void ask('c', 4);
    await settle();
    expect(began).toEqual(['a']);
    gone.abort();
    await settle();
    expect(began).toEqual(['a', 'b gave up', 'c']);
    void ask('late', 1, gone.signal);
    await settle();
    expect(began.at(-1)).toBe('late gave up');
  });
});
