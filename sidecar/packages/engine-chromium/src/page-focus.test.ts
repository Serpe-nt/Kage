import { describe, expect, it } from 'vitest';

import {
  COUNT_LIMIT_MS,
  OWN_MS,
  PRESSES,
  PageFocus,
  RELEASE_LIMIT_MS,
  SETTLED_LIMIT_MS,
} from './page-focus.js';

/** A clock that goes on only as it is told to. */
class Clock {
  private at = 0;
  private rests: { readonly at: number; readonly wake: () => void }[] = [];
  now = () => this.at;
  sleep = (ms: number) =>
    new Promise<void>((wake) => {
      this.rests.push({ at: this.at + ms, wake });
    });

  async go(ms: number): Promise<void> {
    const end = this.at + ms;
    await settle();
    for (;;) {
      this.rests.sort((one, other) => one.at - other.at);
      const [next] = this.rests;
      if (next === undefined || next.at > end) {
        break;
      }
      this.rests.shift();
      this.at = next.at;
      next.wake();
      await settle();
    }
    this.at = end;
  }
}

const settle = async () => {
  for (let turn = 0; turn < 50; turn += 1) {
    await Promise.resolve();
  }
};

/**
 * A tab as Chrome has it: what is in front has the focus, the driver's hold
 * says otherwise, and the page hears of every change of what it is told.
 */
function tab(clock: Clock) {
  const state = {
    /** Whether the page has the browser's own focus. */
    own: false,
    held: true,
    presses: 0,
    gone: false,
    /** Whether the page answers at all. */
    answers: true,
    refuses: null as Error | null,
    /** How long the browser takes to hold the page again. */
    takes: 0,
    heard: [] as string[],
    holds: [] as boolean[],
    failed: [] as unknown[],
  };
  const told = () => state.own || state.held;
  const change = (work: () => void) => {
    const before = told();
    work();
    if (told() !== before) {
      state.heard.push(told() ? 'focus' : 'blur');
    }
  };
  const focus = new PageFocus(
    {
      evaluate: <T>(expression: string) =>
        state.answers
          ? Promise.resolve((expression === PRESSES ? state.presses : told()) as T)
          : new Promise<T>(() => undefined),
      hold: (on) => {
        state.holds.push(on);
        if (on && state.refuses !== null) {
          return Promise.reject(state.refuses);
        }
        change(() => {
          state.held = on;
        });
        return on && state.takes > 0 ? clock.sleep(state.takes) : Promise.resolve();
      },
      gone: () => state.gone,
      failed: (error) => state.failed.push(error),
    },
    clock,
  );
  /** What takes the focus from the page, and gives it back. */
  const front = (own: boolean) => {
    change(() => {
      state.own = own;
    });
  };
  /** A click as the hand makes it; `lands` as the page is given the press, `opens` as it is let go. */
  const click = async (opens: () => void = () => undefined, lands = true) => {
    const before = focus.before();
    await clock.go(COUNT_LIMIT_MS);
    await before;
    focus.pressed();
    if (lands) {
      front(true);
      state.presses += 1;
    }
    await clock.go(90);
    const release = focus.beforeRelease();
    await clock.go(RELEASE_LIMIT_MS);
    await release;
    opens();
    focus.released();
    await clock.go(0);
  };
  return { focus, state, front, click };
}

describe('the focus of the open page', () => {
  it('is its own from the press on, and held again, and a click that opens nothing is not heard, the first neither', async () => {
    const clock = new Clock();
    const { state, click } = tab(clock);
    for (let nth = 0; nth < 3; nth += 1) {
      await click();
      expect(state.held).toBe(false);
      await clock.go(OWN_MS + 200);
      expect(state.held).toBe(true);
    }
    expect(state.holds).toEqual([false, true, false, true, false, true]);
    expect(state.heard).toEqual([]);
  });

  it('is what the click opened’s until the persona is back, and the page hears of both once', async () => {
    const clock = new Clock();
    const { state, front, click } = tab(clock);
    await click(() => {
      front(false);
    });
    await clock.go(20_000);
    expect(state.heard).toEqual(['blur']);
    expect(state.holds).toEqual([false]);
    front(true);
    await clock.go(2_000);
    expect(state.heard).toEqual(['blur', 'focus']);
    expect(state.held).toBe(true);
  });

  it('stays its own over a second click that comes soon', async () => {
    const clock = new Clock();
    const { state, click } = tab(clock);
    await click();
    await clock.go(OWN_MS - 250);
    await click();
    expect(state.holds).toEqual([false]);
    await clock.go(OWN_MS + 200);
    expect(state.holds).toEqual([false, true]);
    expect(state.heard).toEqual([]);
  });

  it('is held again after a click that came before the browser had answered to the last holding', async () => {
    const clock = new Clock();
    const { state, click } = tab(clock);
    state.takes = 2_000;
    await click();
    await clock.go(OWN_MS + 200);
    expect(state.holds).toEqual([false, true]);
    await click();
    expect(state.held).toBe(false);
    await clock.go(6_000);
    expect(state.holds).toEqual([false, true, false, true]);
    expect(state.held).toBe(true);
    expect(state.heard).toEqual([]);
  });

  it('is settled once it is held again, at once where it was long without it', async () => {
    const clock = new Clock();
    const { focus, state, front, click } = tab(clock);
    const settles = async (ms: number) => {
      let done = false;
      void focus.settled().then(() => {
        done = true;
      });
      await clock.go(ms);
      return done;
    };
    expect(await settles(0)).toBe(true);
    await click();
    expect(await settles(OWN_MS - 100)).toBe(false);
    await clock.go(200);
    expect(state.held).toBe(true);
    // After some time it is looked for only once a second.
    await click(() => {
      front(false);
    });
    await clock.go(20_050);
    front(true);
    expect(await settles(0)).toBe(true);
    expect(state.held).toBe(true);
  });

  it('is settled only once the browser has answered to the holding', async () => {
    const clock = new Clock();
    const { focus, state, click } = tab(clock);
    state.takes = 400;
    await click();
    await clock.go(OWN_MS + 100);
    expect(focus.isHeld()).toBe(true);
    let done = false;
    void focus.settled().then(() => {
      done = true;
    });
    await clock.go(200);
    expect(done).toBe(false);
    await clock.go(200);
    expect(done).toBe(true);
  });

  it('is settled where something else has it, and where the page does not answer', async () => {
    const clock = new Clock();
    const { focus, state, front, click } = tab(clock);
    const took = async () => {
      const began = clock.now();
      let ended = Number.NaN;
      void focus.settled().then(() => {
        ended = clock.now();
      });
      await clock.go(5_000);
      return ended - began;
    };
    await click(() => {
      front(false);
    });
    expect(await took()).toBeLessThanOrEqual(OWN_MS + 200);
    expect(focus.isHeld()).toBe(false);
    state.answers = false;
    expect(await took()).toBeLessThanOrEqual(2 * SETTLED_LIMIT_MS + 100);
    expect(state.holds).toEqual([false]);
  });

  it('stays held where the page does not tell of the press: a frame has it, or the page does not answer', async () => {
    const clock = new Clock();
    const { state, click } = tab(clock);
    await click(undefined, false);
    await clock.go(1_000);
    state.answers = false;
    await click();
    await clock.go(1_000);
    expect(state.holds).toEqual([]);
    // The page that answers again is as any.
    state.answers = true;
    await click();
    expect(state.holds).toEqual([false]);
  });

  it('holds the button no longer than a hand does for a page that is busy', async () => {
    const clock = new Clock();
    const { focus, state } = tab(clock);
    const before = focus.before();
    await clock.go(0);
    await before;
    focus.pressed();
    // The press never arrives.
    await clock.go(90);
    let released = false;
    void focus.beforeRelease().then(() => {
      released = true;
    });
    await clock.go(RELEASE_LIMIT_MS);
    expect(released).toBe(true);
    focus.released();
    // Nor is the focus let go once it arrives after all.
    state.presses += 1;
    await clock.go(1_000);
    expect(state.holds).toEqual([]);
  });

  it('says once where it could not be held again, and nothing of a tab that is gone', async () => {
    for (const gone of [false, true]) {
      const clock = new Clock();
      const { state, click } = tab(clock);
      state.refuses = new Error('no answer');
      await click();
      state.gone = gone;
      await clock.go(10_000);
      expect(state.failed).toEqual(gone ? [] : [state.refuses]);
      expect(state.holds).toEqual(gone ? [false] : [false, true]);
    }
  });
});
