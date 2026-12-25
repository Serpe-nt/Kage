import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { InputCovered, type InputDevice, type PageSurface } from '../behavior/device.js';
import { BehaviorError, Human } from '../behavior/human.js';
import { GatedInput, InputGrant, withInputGrant } from '../behavior/input-gate.js';
import { motorProfile } from '../behavior/profile.js';
import { SeededRandom } from '../seeded-random.js';
import { InputBesideFileWindow } from './file-window.js';

const SEED = 'ab'.repeat(32);

/** A page 1000 x 600 with one element, a hand on it, and the browser's file window, open at will. */
function scene(
  change: {
    closes?: () => boolean;
    opens?: (act: string) => boolean;
    moved?: (to: { x: number; y: number }) => void;
  } = {},
) {
  const acts: string[] = [];
  /** Where the pointer was put in the window, and where a button was let go. */
  const releases: { x: number; y: number }[] = [];
  const moves: { x: number; y: number }[] = [];
  const now = { shown: false, keys: true, opening: false };
  /** The windows to choose a file in, the last on top, by where nothing is to be pressed in each. */
  const spots = new Map([[7, { x: 250, y: 777 }]]);
  const over = () => (now.shown ? ([...spots.keys()].at(-1) ?? 3) : 3);
  const does = (act: string) => {
    acts.push(now.shown ? `${act} in the window` : act);
    if (now.shown && act === 'down Escape' && (change.closes?.() ?? true)) {
      now.shown = false;
    } else if (change.opens?.(act) === true) {
      now.shown = true;
    }
    return Promise.resolve();
  };
  let pointer = { x: 600, y: 400 };
  const device: InputDevice & { windowUnderPointer: () => Promise<number> } = {
    screen: { width: 1280, height: 800 },
    pointerPosition: () => Promise.resolve(pointer),
    pointerMove: (x, y) => {
      pointer = { x, y };
      if (now.shown) {
        moves.push(pointer);
      }
      change.moved?.(pointer);
      return Promise.resolve();
    },
    windowUnderPointer: () => Promise.resolve(over()),
    buttonDown: (button) => {
      // It opens after the look and before the press.
      now.shown ||= now.opening;
      now.opening = false;
      return does(`press ${button}`);
    },
    buttonUp: (button) => {
      releases.push(pointer);
      if (now.shown) {
        acts.push(`release ${button} at ${String(pointer.x)},${String(pointer.y)}`);
      }
      return Promise.resolve();
    },
    wheelNotch: (direction) => does(`wheel ${direction}`),
    levelsOf: (key) => ({
      onLayout: true,
      shift: /^[A-Z]$/.test(key),
      altGr: false,
      compose: null,
      keycode: null,
    }),
    prepare: () => Promise.resolve({ characters: [] }),
    unprepare: () => Promise.resolve(),
    keyDown: (key) => does(`down ${key}`),
    keyUp: () => Promise.resolve(),
    flush: () => Promise.resolve(),
    close: () => Promise.resolve(),
  };
  const window = {
    shown: () => Promise.resolve(now.shown),
    takesKeys: () => Promise.resolve(now.shown && now.keys),
    emptySpot: (window: number) => Promise.resolve(now.shown ? (spots.get(window) ?? null) : null),
    close: () => undefined,
  };
  const beside = new InputBesideFileWindow(device, window);
  const surface: PageSurface = {
    metrics: () =>
      Promise.resolve({
        origin: { x: 0, y: 90 },
        viewport: { width: 1000, height: 600 },
        scrollY: 0,
        scrollHeight: 3000,
      }),
    visibleWords: () => Promise.resolve(50),
    boxOf: () => Promise.resolve({ x: 100, y: 100, width: 80, height: 30 }),
    painted: () => Promise.resolve(true),
  };
  const human = new Human({
    device: new GatedInput(beside),
    surface,
    profile: motorProfile(SEED),
    random: new SeededRandom(SEED, 'file window'),
    // As in a request whose page opened no tab.
    cover: {
      on: () => false,
      lifted: () => Promise.resolve(),
      random: () => new SeededRandom(SEED, 'beside'),
    },
  });
  /** Lets the hand do it, whose grant holds, and gives what it threw. */
  const hand = async (work: (human: Human) => Promise<unknown>): Promise<unknown> => {
    const doing = withInputGrant(new InputGrant(), () => work(human)).then(
      () => null,
      (thrown: unknown) => thrown,
    );
    await vi.runAllTimersAsync();
    return doing;
  };
  return { acts, moves, releases, spots, now, device, window, beside, hand };
}

describe('the input beside the browser’s window to choose a file in', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('lets nothing out while the window is shown, but the one key that closes it', async () => {
    const { acts, now, beside } = scene({ closes: () => false });
    now.shown = true;
    await expect(beside.buttonDown('left')).rejects.toBeInstanceOf(InputCovered);
    await expect(beside.keyDown('a')).rejects.toBeInstanceOf(InputCovered);
    await expect(beside.keyDown('Escape')).rejects.toBeInstanceOf(InputCovered);
    await expect(beside.wheelNotch('down')).rejects.toBeInstanceOf(InputCovered);
    expect(acts).toEqual([]);
    // Once it has the keys, for one key alone, and for no other than that.
    expect(await beside.inTheWay.ready?.()).toBe(true);
    await expect(beside.keyDown('Enter')).rejects.toBeInstanceOf(InputCovered);
    await expect(beside.keyDown('Escape')).rejects.toBeInstanceOf(InputCovered);
    expect(await beside.inTheWay.ready?.()).toBe(true);
    await beside.keyDown('Escape');
    await expect(beside.keyDown('Escape')).rejects.toBeInstanceOf(InputCovered);
    expect(acts).toEqual(['down Escape in the window']);
    // Gone since it was given them: the page would have the key.
    expect(await beside.inTheWay.ready?.()).toBe(true);
    now.shown = false;
    await expect(beside.keyDown('Escape')).rejects.toBeInstanceOf(InputCovered);
    await beside.buttonDown('left');
    await beside.keyDown('a');
    expect(acts.slice(1)).toEqual(['press left', 'down a']);
  });

  it('closes it before a click, a text, a key and the wheel, and goes on', async () => {
    const { acts, now, hand } = scene();
    const works: [string, (human: Human) => Promise<unknown>, string[]][] = [
      ['a click', (human) => human.click('#a'), ['press left']],
      ['a text', (human) => human.type('ab', { typos: false }), ['down a', 'down b']],
      ['a key', (human) => human.press('Enter'), ['down Enter']],
    ];
    for (const [what, work, done] of works) {
      acts.length = 0;
      now.shown = true;
      expect(await hand(work), what).toBeNull();
      expect(acts, what).toEqual(['down Escape in the window', ...done]);
    }
    acts.length = 0;
    now.shown = true;
    await hand((human) => human.scrollTo(0.2, performance.now() + 60_000));
    expect(acts[0]).toBe('down Escape in the window');
    expect(acts[1]).toBe('wheel down');
    expect(acts.filter((act) => act.includes('Escape'))).toHaveLength(1);
  });

  it('closes one that opens within a text, and leaves no letter out', async () => {
    let opened = 0;
    const { acts, hand } = scene({ opens: (act) => act === 'down b' && (opened += 1) === 1 });
    expect(await hand((human) => human.type('abC', { typos: false }))).toBeNull();
    expect(acts).toEqual(['down a', 'down b', 'down Escape in the window', 'down Shift', 'down C']);
  });

  it('looks again before the button goes down where one opened under the hand', async () => {
    const { acts, now, hand } = scene();
    const thrown = await hand(async (human) => {
      await human.hover('#a');
      now.shown = true;
      await human.pressButton();
    });
    expect(thrown).toBeInstanceOf(InputCovered);
    expect(acts).toEqual([]);
  });

  it('tells of the left button around its press and its release, and asks the display only after the wait', async () => {
    const { acts, now, device, window } = scene();
    const clicks = {
      before: () => {
        acts.push('before');
        return Promise.resolve();
      },
      pressed: () => acts.push('pressed'),
      beforeRelease: () => {
        acts.push('before the release');
        return Promise.resolve();
      },
      released: () => acts.push('released'),
    };
    const told = new InputBesideFileWindow(device, window, clicks);
    await told.buttonDown('left');
    await told.buttonUp('left');
    const around = ['before', 'press left', 'pressed', 'before the release', 'released'];
    expect(acts.splice(0)).toEqual(around);
    await told.buttonDown('right');
    await told.buttonUp('right');
    expect(acts.splice(0)).toEqual(['press right']);
    // A window that opens during the wait is seen, and nothing goes out.
    clicks.before = () => {
      now.shown = true;
      return Promise.resolve();
    };
    await expect(told.buttonDown('left')).rejects.toBeInstanceOf(InputCovered);
    expect(acts).toEqual([]);
  });

  it('lets a button go beside what it went down on, where the window opened under it', async () => {
    const { acts, moves, now, hand } = scene();
    let at = { x: 0, y: 0 };
    now.opening = true;
    const thrown = await hand(async (human) => {
      await human.hover('#a');
      await human.pressButton();
    });
    expect(thrown).toBeInstanceOf(InputCovered);
    expect(acts).toEqual(['press left in the window', 'release left at 250,777']);
    // In steps, and back to where it was, which is where the hand knows it to be.
    expect(moves).toHaveLength(7);
    at = moves[6] ?? at;
    expect(at.x).toBeGreaterThan(100);
    expect(at.y).toBeLessThan(230);
  });

  it('clicks again once the window that opened under the button is closed', async () => {
    const { acts, now, hand } = scene();
    now.opening = true;
    expect(await hand((human) => human.click('#a'))).toBeNull();
    expect(acts).toEqual([
      'press left in the window',
      'release left at 250,777',
      'down Escape in the window',
      'press left',
    ]);
  });

  it('asks anew before it lets the button go: a second window may have come above', async () => {
    const above = { x: 400, y: 500 };
    const { releases, spots, now, beside } = scene({
      moved: ({ y }) => {
        if (y === 777) {
          spots.set(9, above);
        }
      },
    });
    now.opening = true;
    await beside.buttonDown('left');
    const up = beside.buttonUp('left').catch((thrown: unknown) => thrown);
    await vi.runAllTimersAsync();
    expect(await up).toBeInstanceOf(InputCovered);
    expect(releases).toEqual([above]);
  });

  it('goes on to no other place once the windows are gone, or where they never rest', async () => {
    let far = 0;
    const gone = scene({
      moved: ({ y }) => {
        gone.now.shown &&= y !== 777;
      },
    });
    const restless = scene({
      moved: () => {
        restless.spots.set(7, { x: 250, y: 700 + (far += 1) });
      },
    });
    for (const { now, beside, releases } of [gone, restless]) {
      now.opening = true;
      await beside.buttonDown('left');
      const up = beside.buttonUp('left').catch((thrown: unknown) => thrown);
      await vi.runAllTimersAsync();
      expect(await up).toBeInstanceOf(InputCovered);
      expect(releases).toHaveLength(1);
    }
    expect(gone.releases).toEqual([{ x: 250, y: 777 }]);
  });

  it('lets it go beside also where the work that pressed it is over', async () => {
    const { acts, now, beside } = scene();
    now.opening = true;
    const grant = new InputGrant();
    await withInputGrant(grant, () => new GatedInput(beside).buttonDown('left'));
    const over = grant.revoke();
    await vi.runAllTimersAsync();
    await over;
    expect(acts).toEqual(['press left in the window', 'release left at 250,777']);
  });

  it('lets a button go where it is, where the window opened after it went down', async () => {
    const { acts, moves, now, beside } = scene();
    await beside.buttonDown('left');
    now.shown = true;
    await beside.buttonUp('left');
    expect(acts).toEqual(['press left', 'release left at 600,400']);
    expect(moves).toEqual([]);
  });

  it('gives up where it stays, and presses nothing more while it is there', async () => {
    const { acts, now, hand } = scene({ closes: () => false });
    now.shown = true;
    for (let nth = 0; nth < 2; nth += 1) {
      const thrown = await hand((human) => human.click('#a'));
      expect(thrown).toBeInstanceOf(BehaviorError);
      expect((thrown as BehaviorError).reason).toBe('window_stays');
      expect(acts).toEqual(Array.from({ length: 3 }, () => 'down Escape in the window'));
    }
    now.shown = false;
    expect(await hand((human) => human.click('#a'))).toBeNull();
    expect(acts.at(-1)).toBe('press left');
  });
});
