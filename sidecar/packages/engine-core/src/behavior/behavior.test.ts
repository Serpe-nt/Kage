import { describe, expect, it, vi } from 'vitest';

import { SeededRandom } from '../seeded-random.js';
import { seenLook } from '../testing/seen-look.js';

import type { InTheWay } from './close-by-hand.js';
import {
  InputCovered,
  type Box,
  type Clock,
  type HeardKeys,
  type InputDevice,
  type KeyEar,
  type KeyLevels,
  type PageSurface,
  type Point,
  type SurfaceMetrics,
} from './device.js';
import { BehaviorError, Human, type Cover } from './human.js';
import { PARTS, boxOfPart, partOf, type ElementLook, type PressAsk } from './look.js';
import {
  OVERSHOOT_MIN_DISTANCE,
  fittsTime,
  pathStatistics,
  planClickPoint,
  planMove,
  type Neighbours,
  planWander,
  progress,
} from './mouse.js';
import {
  DEFAULT_TEMPO,
  EMPTY_TAB_LABEL,
  MAX_REDRAWS,
  PACED_DWELL_SIGMA,
  TEMPO_LABEL,
  drawEmptyTabLook,
  drawPacedDwell,
  drawThinking,
  tempo,
} from './pace.js';
import { HUMAN_BOUNDS, MOTOR_PROFILE_LABEL, motorProfile, profileVector } from './profile.js';
import { drawDwell, planFlick, readingPause, scrollsBack } from './scroll.js';
import { TAB_LEFT, leftByTab, movesFocus } from './tab-left.js';
import {
  REPRESS_MS,
  drawHandTravel,
  drawKeyInterval,
  drawKeyRepeat,
  keyIntervals,
  planTyping,
} from './typing.js';

/** Twenty personas, as many as the pool has proxies. */
const SEEDS = Array.from({ length: 20 }, (_unused, index) =>
  (index + 1).toString(16).padStart(2, '0').repeat(32),
);
const seed = SEEDS[0] ?? '';
const stream = (label: string, of = seed) => new SeededRandom(of, label);
/** Dead keys by the combining mark they add, as the X display's device names them. */
const DEAD: Readonly<Record<string, string>> = Object.fromEntries(
  (
    [
      [0x300, 'Dead:grave'],
      [0x301, 'Dead:acute'],
      [0x302, 'Dead:circumflex'],
      [0x303, 'Dead:tilde'],
      [0x327, 'Dead:cedilla'],
    ] as const
  ).map(([mark, name]) => [String.fromCodePoint(mark), name]),
);
const MARK_OF = Object.fromEntries(Object.entries(DEAD).map(([mark, name]) => [name, mark]));
/** Accents a dead key and the space bar make, by the mark (F244). */
const SPACING: Readonly<Record<string, string>> = { '\u0302': '^', '\u0300': '`', '\u0303': '~' };
const SPACING_MARK = Object.fromEntries(
  Object.entries(SPACING).map(([mark, accent]) => [accent, mark]),
);

/**
 * The letters next to each letter key, by the German QWERTZ letters the
 * keys carry, as the X display's device has them (typing-04).
 */
const QWERTZ_NEIGHBOURS: Readonly<Record<string, string>> = {
  a: 'qsy',
  b: 'vghn',
  c: 'xdfv',
  d: 'serfcx',
  e: 'wrsd',
  f: 'drtgvc',
  g: 'ftzhbv',
  h: 'gzujnb',
  i: 'ujko',
  j: 'huikmn',
  k: 'jiolm',
  l: 'kop',
  m: 'njk',
  n: 'bhjm',
  o: 'iklp',
  p: 'ol',
  q: 'wa',
  r: 'edft',
  s: 'awedxy',
  t: 'rfgz',
  u: 'zhji',
  v: 'cfgb',
  w: 'qase',
  x: 'ysdc',
  y: 'asx',
  z: 'tghu',
};

/**
 * The neighbours of each letter on a layout, small letters and capitals:
 * `moved` names what a German letter's key types on that layout where it
 * differs (on a US keyboard the German `z` key types `y`).
 */
function neighboursOn(moved: Readonly<Record<string, string>> = {}): Record<string, string> {
  const on = (letter: string) => moved[letter] ?? letter;
  const table: Record<string, string> = {};
  for (const [letter, next] of Object.entries(QWERTZ_NEIGHBOURS)) {
    const small = Array.from(next)
      .map(on)
      .filter((neighbour) => /^\p{L}$/u.test(neighbour))
      .join('');
    if (small !== '' && /^\p{L}$/u.test(on(letter))) {
      table[on(letter)] = small;
      table[on(letter).toUpperCase()] = small.toUpperCase();
    }
  }
  return table;
}

/**
 * A keyboard as a device knows it: each key's characters, plain, with
 * Shift, with AltGr and with both, by key code. A character no key has is
 * made with a dead key where the keyboard has one for it, and else lent
 * a key of its own, its small letter's (a capital with Shift), as the X
 * display's device lends one before the text.
 */
function keyboard(
  keys: readonly (readonly string[])[],
  neighbours: Readonly<Record<string, string>> = {},
): (key: string) => KeyLevels {
  const SPARE = 250;
  const levels = new Map<string, KeyLevels>();
  // The key `prepare` lends each character, by its small letter.
  const lent = new Map<string, number>();
  const named = ['Enter', 'Tab', 'Backspace', ' '];
  for (const [index, row] of [...named.map((name) => [name]), ...keys].entries()) {
    row.forEach((character, column) => {
      if (character !== '' && !levels.has(character)) {
        levels.set(character, {
          shift: column % 2 === 1,
          altGr: column >= 2,
          onLayout: true,
          keycode: 10 + index,
          compose: null,
          ...(neighbours[character] === undefined ? {} : { neighbours: neighbours[character] }),
        });
      }
    });
  }
  return (key) => {
    const known = levels.get(key);
    if (known !== undefined) {
      return known;
    }
    const accent = SPACING_MARK[key];
    const [base, mark, ...rest] =
      accent === undefined ? Array.from(key.normalize('NFD')) : [' ', accent];
    const dead = mark === undefined ? undefined : DEAD[mark];
    if (base !== undefined && dead !== undefined && rest.length === 0) {
      if (levels.has(dead) && levels.has(base)) {
        return {
          shift: false,
          altGr: false,
          onLayout: true,
          keycode: null,
          compose: { dead, base },
        };
      }
    }
    const small = Array.from(key).length === 1 ? key.toLowerCase() : key;
    const keycode = lent.get(small) ?? SPARE - lent.size;
    lent.set(small, keycode);
    return { shift: small !== key, altGr: false, onLayout: false, keycode, compose: null };
  };
}
/** Keys of plain ASCII characters, each written as its characters. */
const keysOf = (keys: string) => keys.split(' ').map((key) => key.split(''));
const letters = (row: string) => row.split('').map((letter) => [letter, letter.toUpperCase()]);
const usLayout = keyboard(
  [
    ...keysOf('1! 2@ 3# 4$ 5% 6^ 7& 8* 9( 0) -_ =+'),
    ...letters('qwertyuiopasdfghjklzxcvbnm'),
    ...keysOf('[{ ]} \\| ;: \'" ,< .> /? `~'),
  ],
  neighboursOn({ y: 'z', z: 'y' }),
);
/** France's AZERTY, its letters only (typing-04). */
const frenchLayout = keyboard(
  [...letters('azertyuiopqsdfghjklmwxcvbn')],
  neighboursOn({ q: 'a', w: 'z', a: 'q', z: 'y', y: 'w', m: ',' }),
);
/** The German layout, with its AltGr levels: `@` on Q, `€` on E, `{` on 7. */
const germanLayout = keyboard(
  [
    ['1', '!', '¹', '¡'],
    ['2', '"', '²'],
    ['3', '§', '³', '£'],
    ['4', '$', '¼', '¤'],
    ['5', '%', '½'],
    ['6', '&', '¬'],
    ['7', '/', '{'],
    ['8', '(', '['],
    ['9', ')', ']', '±'],
    ['0', '=', '}', '°'],
    ['ß', '?', '\\', '¿'],
    ['q', 'Q', '@', 'Ω'],
    ['e', 'E', '€'],
    ['m', 'M', 'µ', 'º'],
    ['+', '*', '~'],
    ['<', '>', '|'],
    ['#', "'"],
    [',', ';', '·', '×'],
    ['.', ':', '…', '÷'],
    ['-', '_', '–', '—'],
    // The key right of ß: `´` and, with Shift, `` ` `` as dead keys, the cedilla with AltGr.
    ['Dead:acute', 'Dead:grave', 'Dead:cedilla'],
    ['Dead:circumflex', '°'],
    ...letters('wrtzuiopasdfghjklyxcvbnüöä'),
  ],
  neighboursOn(),
);
/** The same keyboard, as a device that cannot say where a key lies. */
const unplaced =
  (layout: (key: string) => KeyLevels) =>
  (key: string): KeyLevels => ({ ...layout(key), keycode: null });

/**
 * The presses of a plan that come while their key is still down, by the
 * keys of a keyboard, and the text the plan leaves in a field.
 */
function replay(
  plan: { readonly actions: readonly { t: number; action: 'down' | 'up'; key: string }[] },
  layout: (key: string) => KeyLevels,
) {
  const down = new Map<number | string, number>();
  const whileHeld: string[] = [];
  const typed: string[] = [];
  // A dead key waits for the next letter and puts its mark on it.
  let mark = '';
  for (const action of plan.actions) {
    if (action.key === 'Shift' || action.key === 'AltGraph') {
      continue;
    }
    const key = layout(action.key).keycode ?? action.key;
    const held = down.get(key) ?? 0;
    if (action.action === 'down') {
      if (held > 0) {
        whileHeld.push(`${action.key} at ${action.t} ms`);
      }
      const dead = MARK_OF[action.key];
      if (dead !== undefined) {
        mark = dead;
      } else if (action.key === 'Backspace') {
        typed.pop();
      } else if (action.key === ' ' && mark !== '') {
        typed.push(SPACING[mark] ?? ' ');
        mark = '';
      } else {
        typed.push(`${action.key}${mark}`.normalize('NFC'));
        mark = '';
      }
    }
    down.set(key, held + (action.action === 'down' ? 1 : -1));
  }
  return { whileHeld, typed: typed.join('') };
}

describe('motor profiles', () => {
  it('gives one persona one hand, always the same', () => {
    expect(motorProfile(seed)).toEqual(motorProfile(seed));
    expect(motorProfile(seed).id).toMatch(/^[0-9a-f]{16}$/);
    expect(MOTOR_PROFILE_LABEL).toBe('motor-profile-v1');
  });

  it('keeps every hand inside human bounds', () => {
    const inside = (value: number, range: readonly [number, number]) => {
      expect(value).toBeGreaterThanOrEqual(range[0]);
      expect(value).toBeLessThanOrEqual(range[1]);
    };
    for (const each of SEEDS) {
      const profile = motorProfile(each);
      inside(profile.fitts.a, HUMAN_BOUNDS.fittsA);
      inside(profile.fitts.b, HUMAN_BOUNDS.fittsB);
      inside(profile.velocityPeak, HUMAN_BOUNDS.velocityPeak);
      inside(profile.curvature.bias, HUMAN_BOUNDS.curvatureBias);
      inside(profile.tremor, HUMAN_BOUNDS.tremor);
      inside(profile.overshoot.probability, HUMAN_BOUNDS.overshootProbability);
      inside(profile.overshoot.size, HUMAN_BOUNDS.overshootSize);
      inside(profile.hover.median, HUMAN_BOUNDS.hoverMedian);
      inside(profile.buttonHold.mean, HUMAN_BOUNDS.buttonHold);
      inside(profile.wheel.notches, HUMAN_BOUNDS.wheelNotches);
      inside(profile.reading.wordsPerMinute, HUMAN_BOUNDS.wordsPerMinute);
      inside(profile.reading.attention, HUMAN_BOUNDS.attention);
      inside(profile.reading.scrollBack, HUMAN_BOUNDS.scrollBack);
      inside(profile.dwell.median, HUMAN_BOUNDS.dwellMedian);
      inside(profile.dwell.sigma, HUMAN_BOUNDS.dwellSigma);
      inside(profile.typing.interval, HUMAN_BOUNDS.keyIntervalMedian);
      inside(profile.typing.hold, HUMAN_BOUNDS.keyHold);
      inside(profile.typing.typoRate, HUMAN_BOUNDS.typoRate);
      expect([4, 8]).toContain(profile.pollInterval);
      expect(profile.overshoot.pause[1]).toBeGreaterThan(profile.overshoot.pause[0]);
      expect(profile.wander[1]).toBeGreaterThan(profile.wander[0]);
    }
  });

  it('gives twenty personas twenty different hands', () => {
    const profiles = SEEDS.map(motorProfile);
    expect(new Set(profiles.map((profile) => profile.id)).size).toBe(20);
    const vectors = profiles.map(profileVector);
    let nearest = Number.POSITIVE_INFINITY;
    for (const [index, a] of vectors.entries()) {
      for (const b of vectors.slice(index + 1)) {
        nearest = Math.min(nearest, Math.hypot(...a.map((value, at) => value - (b[at] ?? 0))));
      }
      for (const value of a) {
        expect(value).toBeGreaterThanOrEqual(0);
        expect(value).toBeLessThanOrEqual(1);
      }
    }
    // The two most alike of twenty still differ by a clear margin over
    // sixteen traits; equal hands would be at distance zero.
    expect(nearest).toBeGreaterThan(0.35);
    // No trait is the same for everybody.
    for (let trait = 0; trait < (vectors[0]?.length ?? 0); trait += 1) {
      const values = vectors.map((vector) => vector[trait] ?? 0);
      expect(Math.max(...values) - Math.min(...values)).toBeGreaterThan(0.4);
    }
    // Both sides of every coin turn up.
    expect(new Set(profiles.map((profile) => profile.curvature.side)).size).toBe(2);
  });
});

describe('mouse paths', () => {
  const from = { x: 120, y: 640 };
  const to = { x: 1180, y: 210 };
  const plans = (count: number, of = seed, target = to, size = 40) => {
    const random = stream('paths', of);
    const profile = motorProfile(of);
    return Array.from({ length: count }, () => planMove(from, target, size, profile, random));
  };

  it('plans the same path for the same seeds, and another for another request', () => {
    const profile = motorProfile(seed);
    const again = () => planMove(from, to, 40, profile, stream('behavior:r1'));
    expect(again()).toEqual(again());
    expect(planMove(from, to, 40, profile, stream('behavior:r2')).samples).not.toEqual(
      again().samples,
    );
  });

  it('never draws a straight line, and ends on the target in whole pixels', () => {
    for (const each of SEEDS) {
      for (const path of plans(12, each)) {
        const measured = pathStatistics(path.samples);
        expect(measured).not.toBeNull();
        expect(measured?.straightness).toBeGreaterThan(1.0005);
        expect(measured?.maxDeviation).toBeGreaterThan(1.5);
        expect(path.samples.at(-1)).toMatchObject(to);
        expect(
          path.samples.every((sample) => Number.isInteger(sample.x) && Number.isInteger(sample.y)),
        ).toBe(true);
        // Time only moves forward, and a mouse does not report standing still.
        for (let index = 1; index < path.samples.length; index += 1) {
          const now = path.samples[index];
          const before = path.samples[index - 1];
          expect(now?.t).toBeGreaterThan(before?.t ?? 0);
          expect(now?.x === before?.x && now?.y === before?.y).toBe(false);
        }
      }
    }
  });

  it('moves with one peak of speed, reached early: a fast start and a slow approach', () => {
    for (const each of SEEDS.slice(0, 8)) {
      const profile = motorProfile(each);
      const direct = plans(40, each).filter((path) => !path.overshoot);
      const peaks = direct.map((path) => pathStatistics(path.samples)?.peakAt ?? 0);
      const mean = peaks.reduce((sum, value) => sum + value, 0) / peaks.length;
      // The peak sits where the persona's profile puts it, before the middle.
      expect(mean).toBeGreaterThan(0.18);
      expect(mean).toBeLessThan(0.5);
      expect(Math.abs(mean - profile.velocityPeak)).toBeLessThan(0.14);
      for (const path of direct) {
        const measured = pathStatistics(path.samples);
        // Not a constant speed: the fastest stretch is well above the average.
        expect(
          (measured?.peakSpeed ?? 0) / ((measured?.travelled ?? 0) / (measured?.duration ?? 1)),
        ).toBeGreaterThan(1.4);
        // The reporting interval varies a little, as a real mouse's does.
        expect(measured?.intervalSpread).toBeGreaterThan(1.05);
      }
    }
    expect(progress(0, 0.4)).toBe(0);
    expect(progress(1, 0.4)).toBe(1);
    expect(progress(0.4, 0.4)).toBeCloseTo(0.5, 5);
    expect(progress(2, 0.4)).toBe(1);
  });

  it('compares the times between positions only where there are two of them (F274)', () => {
    const moved = (...times: number[]) =>
      pathStatistics(times.map((time, index) => ({ t: time, x: index * 60, y: index * index })));
    // Two events a busy page heard at one time leave a single interval.
    expect(moved(0, 0, 140)?.intervalSpread).toBeNull();
    expect(moved(0, 70, 140)?.intervalSpread).toBe(1);
    expect(moved(0, 40, 140)?.intervalSpread).toBe(2.5);
  });

  it('takes the time Fitts measured: longer for far and for small targets', () => {
    const profile = motorProfile(seed);
    expect(fittsTime(profile, 800, 20)).toBeGreaterThan(fittsTime(profile, 200, 20));
    expect(fittsTime(profile, 800, 20)).toBeGreaterThan(fittsTime(profile, 800, 200));
    const durations = plans(60)
      .filter((path) => !path.overshoot)
      .map((path) => path.duration);
    const expected = fittsTime(profile, Math.hypot(to.x - from.x, to.y - from.y), 40);
    const mean = durations.reduce((sum, value) => sum + value, 0) / durations.length;
    expect(Math.abs(mean - expected) / expected).toBeLessThan(0.15);
    // One person is not equally fast every time.
    expect(Math.max(...durations) - Math.min(...durations)).toBeGreaterThan(expected * 0.2);
  });

  it('overshoots long movements as often as the persona does, and never short ones', () => {
    for (const each of SEEDS.slice(0, 6)) {
      const profile = motorProfile(each);
      const long = plans(400, each);
      const share = long.filter((path) => path.overshoot).length / long.length;
      expect(Math.abs(share - profile.overshoot.probability)).toBeLessThan(0.07);
      const missed = long.find((path) => path.overshoot);
      // An overshoot goes past the target and comes back to it.
      const farthest = Math.max(
        ...(missed?.samples ?? []).map((sample) =>
          Math.hypot(sample.x - from.x, sample.y - from.y),
        ),
      );
      expect(farthest).toBeGreaterThan(Math.hypot(to.x - from.x, to.y - from.y));
      expect(missed?.samples.at(-1)).toMatchObject(to);
      const near = plans(200, each, { x: from.x + OVERSHOOT_MIN_DISTANCE - 60, y: from.y });
      expect(near.some((path) => path.overshoot)).toBe(false);
    }
  });

  it('stays level with what it rests on, on its way to something beside it (F699)', () => {
    const rest: Box = { x: 1760, y: 130, width: 160, height: 30 };
    const inside = ({ x, y }: Point, { x: left, y: top, width, height }: Box) =>
      x >= left && x < left + width && y >= top && y < top + height;
    // To its left, a lower one behind a gap, overlapping it, and below.
    const targets: [Box, Box][] = [
      [
        { x: 1600, y: 130, width: 160, height: 30 },
        { x: 1600, y: 130, width: 320, height: 30 },
      ],
      [
        { x: 1440, y: 130, width: 172, height: 18 },
        { x: 1440, y: 130, width: 480, height: 30 },
      ],
      [
        { x: 1500, y: 125, width: 270, height: 40 },
        { x: 1500, y: 125, width: 420, height: 40 },
      ],
      [
        { x: 1760, y: 250, width: 160, height: 30 },
        { x: 1760, y: 130, width: 160, height: 150 },
      ],
    ];
    let left = 0;
    for (const each of SEEDS) {
      const profile = motorProfile(each);
      const [points, free, kept] = [stream('points', each), stream('m', each), stream('m', each)];
      for (const [target, room] of targets) {
        for (let nth = 0; nth < 20; nth += 1) {
          const [a, b] = [planClickPoint(rest, points), planClickPoint(target, points)];
          const size = Math.min(target.width, target.height);
          const bent = planMove(a, b, size, profile, free);
          const path = planMove(a, b, size, profile, kept, { rest, target });
          expect(path.samples.filter((at) => !inside(at, room))).toEqual([]);
          expect(path.samples.at(-1)).toMatchObject(b);
          if (bent.samples.every((at) => inside(at, room) && (at.x < 1760 || inside(at, rest)))) {
            expect(path).toEqual(bent);
          } else {
            left += 1;
          }
        }
        // As many draws as ever: what comes after is the same.
        expect(kept.next()).toBe(free.next());
      }
    }
    expect(left).toBeGreaterThan(100);
  });

  it('keeps the whole bend on the way to anything that is no neighbour (F699)', () => {
    const rest: Box = { x: 1000, y: 500, width: 120, height: 30 };
    const point = { x: 1060, y: 515 };
    const others: Box[] = [
      // Level with it and far away; near and not level with it; and one a straight line leaves it for.
      { x: 200, y: 500, width: 120, height: 30 },
      { x: 860, y: 560, width: 120, height: 30 },
      { x: 860, y: 500, width: 130, height: 400 },
    ];
    for (const each of SEEDS) {
      for (const target of others) {
        const go = (neighbours?: Neighbours) =>
          planMove(
            point,
            { x: target.x + 20, y: target.y + target.height - 5 },
            30,
            motorProfile(each),
            stream('far', each),
            neighbours,
          );
        expect(go({ rest, target })).toEqual(go());
      }
    }
  });

  it('has nothing to plan for a pointer that is already there', () => {
    const still = planMove(
      from,
      { x: from.x + 0.2, y: from.y },
      40,
      motorProfile(seed),
      stream('still'),
    );
    expect(still).toMatchObject({ samples: [], duration: 0, overshoot: false });
    expect(pathStatistics(still.samples)).toBeNull();
  });

  it('clicks near the middle of an element, not on its centre every time, never outside', () => {
    const box: Box = { x: 300, y: 200, width: 120, height: 36 };
    const random = stream('clicks');
    const points = Array.from({ length: 300 }, () => planClickPoint(box, random));
    for (const point of points) {
      expect(point.x).toBeGreaterThan(box.x);
      expect(point.x).toBeLessThan(box.x + box.width);
      expect(point.y).toBeGreaterThan(box.y);
      expect(point.y).toBeLessThan(box.y + box.height);
    }
    expect(new Set(points.map((point) => `${point.x},${point.y}`)).size).toBeGreaterThan(100);
    const meanX = points.reduce((sum, point) => sum + point.x, 0) / points.length;
    expect(Math.abs(meanX - 360)).toBeLessThan(6);
    // A tiny element still gets a click inside it.
    const tiny = planClickPoint({ x: 10, y: 10, width: 4, height: 4 }, random);
    expect(Math.abs(tiny.x - 12)).toBeLessThanOrEqual(1);
    expect(Math.abs(tiny.y - 12)).toBeLessThanOrEqual(1);
  });

  it('keeps the click on an element of a pixel or two, and moves no other (F426)', () => {
    /** The point as it was planned before, which could lie on the far edge. */
    const before = (box: Box, random: SeededRandom) => {
      const near = (center: number, size: number) => {
        const reach = Math.max(0, size / 2 - Math.min(3, size / 4));
        const offset = Math.max(-reach, Math.min(reach, random.normal(0, size / 6)));
        return Math.round(center + offset);
      };
      return {
        x: near(box.x + box.width / 2, box.width),
        y: near(box.y + box.height / 2, box.height),
      };
    };
    const within = (point: number, start: number, size: number) =>
      point >= start && point < start + size;
    const boxes = stream('thin boxes');
    let beside = 0;
    for (let count = 0; count < 2000; count += 1) {
      const fraction = count % 2 === 0 ? 0 : boxes.uniform(0, 1);
      const box: Box = {
        x: Math.floor(boxes.uniform(0, 900)) + fraction,
        y: Math.floor(boxes.uniform(0, 900)) + fraction,
        width: boxes.uniform(1, 2),
        height: count % 3 === 0 ? 1 : 2,
      };
      const point = planClickPoint(box, stream(`thin ${count}`));
      expect([box, within(point.x, box.x, box.width)]).toEqual([box, true]);
      expect([box, within(point.y, box.y, box.height)]).toEqual([box, true]);
      beside += within(before(box, stream(`thin ${count}`)).y, box.y, box.height) ? 0 : 1;
    }
    expect(beside).toBeGreaterThan(100);
    // Above two pixels the same seed gives the point it always gave.
    for (let count = 0; count < 5000; count += 1) {
      const box: Box = {
        x: boxes.uniform(-50, 1800),
        y: boxes.uniform(-50, 1000),
        width: 2.001 + boxes.uniform(0, count % 2 === 0 ? 4 : 900),
        height: 2.001 + boxes.uniform(0, count % 3 === 0 ? 4 : 300),
      };
      const label = `ordinary ${count}`;
      expect([box, planClickPoint(box, stream(label))]).toEqual([box, before(box, stream(label))]);
    }
  });

  it('wanders slowly and stays inside the page', () => {
    const area: Box = { x: 0, y: 80, width: 800, height: 500 };
    const random = stream('wander');
    const profile = motorProfile(seed);
    for (let count = 0; count < 100; count += 1) {
      const path = planWander({ x: 790, y: 570 }, area, profile, random);
      expect(path.overshoot).toBe(false);
      expect(path.to.x).toBeLessThanOrEqual(796);
      expect(path.to.y).toBeLessThanOrEqual(576);
      expect(path.to.y).toBeGreaterThanOrEqual(84);
    }
  });
});

describe('typing', () => {
  const profile = motorProfile(seed);
  const text = 'The quick brown Fox jumps over 13 lazy dogs, twice!';

  it('plans the same keys for the same seeds', () => {
    const plan = () => planTyping(text, usLayout, profile, stream('typing'), { typos: false });
    expect(plan()).toEqual(plan());
  });

  it("keeps every interval inside the spec, around the persona's own median", () => {
    for (const each of SEEDS) {
      const hand = motorProfile(each);
      const plan = planTyping(text.repeat(4), usLayout, hand, stream('typing', each), {
        typos: false,
      });
      const intervals = keyIntervals(plan.actions);
      expect(intervals).toHaveLength(text.length * 4 - 1);
      for (const interval of intervals) {
        expect(interval).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[0] - 0.11);
        expect(interval).toBeLessThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[1] + 0.11);
      }
      const sorted = [...intervals].sort((a, b) => a - b);
      const median = sorted[Math.floor(sorted.length / 2)] ?? 0;
      expect(Math.abs(median - hand.typing.interval)).toBeLessThan(18);
      // Not a metronome.
      expect(new Set(intervals.map((interval) => Math.round(interval))).size).toBeGreaterThan(25);
    }
  });

  it('holds Shift for a capital, across neighbouring ones, and lets it go again', () => {
    const plan = planTyping('aBCd', usLayout, profile, stream('shift'), { typos: false });
    const order = plan.actions.map((action) => `${action.action}:${action.key}`);
    const at = (entry: string) => order.indexOf(entry);
    expect(order.filter((entry) => entry === 'down:Shift')).toHaveLength(1);
    expect(at('down:a')).toBeLessThan(at('down:Shift'));
    expect(at('down:Shift')).toBeLessThan(at('down:B'));
    expect(at('down:C')).toBeLessThan(at('up:Shift'));
    expect(at('up:Shift')).toBeLessThan(at('down:d'));
    // A text that ends on a capital still lets the key go.
    const ending = planTyping('aB', usLayout, profile, stream('shift'), { typos: false });
    expect(ending.actions.at(-1)).toMatchObject({ action: 'up' });
    expect(ending.actions.filter((action) => action.key === 'Shift')).toHaveLength(2);
    // Every key that went down came up, and time never runs backwards.
    for (const planned of [plan, ending]) {
      const down = planned.actions.filter((action) => action.action === 'down').length;
      expect(planned.actions.length).toBe(down * 2);
      for (let index = 1; index < planned.actions.length; index += 1) {
        expect(planned.actions[index]?.t).toBeGreaterThanOrEqual(
          planned.actions[index - 1]?.t ?? 0,
        );
      }
      expect(planned.duration).toBe(planned.actions.at(-1)?.t);
    }
  });

  it('uses AltGr where the layout needs it, and Enter and Tab for line breaks and tabs', () => {
    const plan = planTyping('a@\n\tb', germanLayout, profile, stream('altgr'), { typos: false });
    const keys = plan.actions
      .filter((action) => action.action === 'down')
      .map((action) => action.key);
    expect(keys).toEqual(['a', 'AltGraph', '@', 'Enter', 'Tab', 'b']);
    expect(plan.actions.filter((action) => action.key === 'AltGraph')).toHaveLength(2);
  });

  it('lets a key go before it goes down again: a doubled letter is two presses (F202)', () => {
    // A key pressed while it is down sends nothing on a real keyboard, and
    // the X display drops such a press: `hello` arrived as `helo`.
    const doubled = 'Hello, Mississippi! Lloyd paid 2000 for aaa';
    for (const each of SEEDS) {
      const hand = motorProfile(each);
      for (const typos of [false, true]) {
        // A letter and its capital are one key, also for a device that cannot say.
        for (const layout of [usLayout, unplaced(usLayout)]) {
          const plan = planTyping(doubled, layout, hand, stream('doubled', each), { typos });
          const seen = replay(plan, usLayout);
          expect(seen.whileHeld).toEqual([]);
          expect(seen.typed).toBe(doubled);
        }
        const plan = planTyping(doubled, usLayout, hand, stream('doubled', each), { typos });
        // The second press waits for the first to come up, and stays a typist's.
        for (const interval of keyIntervals(plan.actions)) {
          expect(interval).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[0] - 0.11);
          expect(interval).toBeLessThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[1] + 0.11);
        }
      }
    }
  });

  it('lets a key go before any of its levels goes down: 5 then %, q then @ (browser-06)', () => {
    // Two characters on one key with Shift or AltGr are one key too: on
    // the German layout `25%` arrived as `25` and `q@` as `q`.
    const pairs = '25% 1! 7/ 5% q@ e€ -_ .: 0= ß? 7{ +* <| mµ';
    const layouts = [
      { name: 'German', layout: germanLayout },
      { name: 'US', layout: usLayout },
    ];
    for (const { name, layout } of layouts) {
      for (const each of SEEDS) {
        const hand = motorProfile(each);
        for (const typos of [false, true]) {
          const text = name === 'US' ? '25% 1! 7& 5% 2@ -_ 0) =+ ;: /? `~' : pairs;
          const plan = planTyping(text.repeat(3), layout, hand, stream('levels', each), { typos });
          const seen = replay(plan, layout);
          expect(seen.whileHeld, `${name}, seed ${each.slice(0, 4)}`).toEqual([]);
          expect(seen.typed).toBe(text.repeat(3));
          for (const interval of keyIntervals(plan.actions)) {
            expect(interval).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[0] - 0.11);
            expect(interval).toBeLessThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[1] + 0.11);
          }
        }
      }
    }
    // Characters the layout lacks share the key the device lends them.
    const lent = planTyping('жюжж', germanLayout, profile, stream('lent'), { typos: false });
    expect(replay(lent, germanLayout).whileHeld).toEqual([]);
  });

  it('plans a text with no two characters on one key as it did before (browser-06)', () => {
    // `7/` is one key in Germany and two in the US: only where a press
    // waits does a plan move, and the moment is drawn only for it.
    const text = 'Order 7/12 shipped to Zürich, 25 % off; call +49 30 1234!';
    for (const each of SEEDS) {
      const hand = motorProfile(each);
      for (const typos of [false, true]) {
        const plan = (layout: (key: string) => KeyLevels) =>
          planTyping(text, layout, hand, stream('same', each), { typos });
        expect(plan(usLayout)).toEqual(plan(unplaced(usLayout)));
      }
    }
    // Where a German key is pressed again too soon, it is.
    const moved = SEEDS.filter((each) => {
      const plan = (layout: (key: string) => KeyLevels) =>
        planTyping('7/7/7/7/7/7/', layout, motorProfile(each), stream('same', each), {
          typos: false,
        });
      return JSON.stringify(plan(germanLayout)) !== JSON.stringify(plan(unplaced(germanLayout)));
    });
    expect(moved.length).toBeGreaterThan(0);
  });

  it('plans a text whose characters are lent keys the same, whichever keys are free (the review of #115)', () => {
    // Characters past the free spare keys share the one key lent at the
    // press, and how many are free depends on another typing's keys on
    // their way back (F252): the plan drew a repress for two such
    // characters in a row, so the draws depended on that moment.
    const text = 'жюя Жюя ыэ';
    const lent =
      (keycodeOf: (key: string) => number) =>
      (key: string): KeyLevels => {
        const levels = usLayout(key);
        return /\p{Script=Cyrillic}/u.test(key)
          ? { ...levels, onLayout: false, keycode: keycodeOf(key.toLowerCase()) }
          : levels;
      };
    const own = lent((key) => 200 + ((key.codePointAt(0) ?? 0) % 50));
    const shared = lent(() => 255);
    for (const each of SEEDS) {
      const hand = motorProfile(each);
      const plan = (layout: (key: string) => KeyLevels) =>
        planTyping(text, layout, hand, stream('spares', each), { typos: false });
      expect(plan(shared)).toEqual(plan(own));
    }
  });

  it('types a letter the layout lacks with its dead key, as a German typist does (browser-07)', () => {
    // On the German layout `é` is `´` then `e`, `è` is Shift `´` then `e`,
    // `ç` is AltGr `´` then `c`; `ж` has neither and is lent a key.
    const text = 'Café au lait, García, ça va, crème brûlée, Ελλάδα ж';
    for (const each of SEEDS) {
      const hand = motorProfile(each);
      for (const typos of [false, true]) {
        const plan = planTyping(text, germanLayout, hand, stream('dead', each), { typos });
        const seen = replay(plan, germanLayout);
        expect(seen.whileHeld).toEqual([]);
        expect(seen.typed).toBe(text);
        const presses = plan.actions.filter((action) => action.action === 'down');
        // No letter that a dead key makes is pressed as itself.
        expect(presses.filter((press) => 'éíçèûá'.includes(press.key))).toEqual([]);
        // `é` twice and `í`; `è` is the grave.
        expect(presses.filter((press) => press.key === 'Dead:acute')).toHaveLength(3);
        expect(presses.some((press) => press.key === 'Dead:cedilla')).toBe(true);
        expect(presses.some((press) => press.key === 'Dead:circumflex')).toBe(true);
        for (const interval of keyIntervals(plan.actions)) {
          expect(interval).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[0] - 0.11);
          expect(interval).toBeLessThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[1] + 0.11);
        }
        // Every key, dead or lent, is held as long as any other.
        const downAt = new Map<string, number>();
        for (const action of plan.actions) {
          if (action.action === 'down') {
            downAt.set(action.key, action.t);
          } else if (action.key !== 'Shift' && action.key !== 'AltGraph') {
            const held = action.t - (downAt.get(action.key) ?? Number.NaN);
            expect(held).toBeGreaterThanOrEqual(35 - 0.11);
            expect(held).toBeLessThanOrEqual(160 + 0.11);
          }
        }
      }
    }
  });

  it('makes a typo now and then when asked, notices it, and takes it back', () => {
    const clumsy = { ...profile, typing: { ...profile.typing, typoRate: 0.2 } };
    const plan = planTyping(text.repeat(3), usLayout, clumsy, stream('typos'), { typos: true });
    expect(plan.typos).toBeGreaterThan(8);
    const presses = plan.actions.filter(
      (action) => action.action === 'down' && action.key !== 'Shift',
    );
    expect(presses.filter((action) => action.key === 'Backspace')).toHaveLength(plan.typos);
    // What is left after the corrections is the text.
    const typed: string[] = [];
    for (const press of presses) {
      if (press.key === 'Backspace') {
        typed.pop();
      } else {
        typed.push(press.key);
      }
    }
    expect(typed.join('')).toBe(text.repeat(3));
    // Noticing takes longer than typing; the cadence around it stays a typist's.
    for (const interval of keyIntervals(plan.actions)) {
      expect(interval).toBeLessThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[1] + 0.11);
    }
    const careful = planTyping(text, usLayout, clumsy, stream('typos'), { typos: false });
    expect(careful.typos).toBe(0);
  });

  it("slips onto a key next to the one meant on the persona's own layout, on its level (typing-04)", () => {
    // The table of neighbours was German QWERTZ's, by character, on every
    // layout: on AZERTY a slip `s` or `y` for `a`, keys far from it.
    const azerty = neighboursOn({ q: 'a', w: 'z', a: 'q', z: 'y', y: 'w', m: ',' });
    const clumsy = { ...profile, typing: { ...profile.typing, typoRate: 0.3 } };
    const sentence = 'Quand Marie a pris sa valise, Quentin attendait a la gare de Lyon';
    let slips = 0;
    for (const each of SEEDS.slice(0, 6)) {
      const plan = planTyping(sentence, frenchLayout, clumsy, stream('azerty', each), {
        typos: true,
      });
      const presses = plan.actions
        .filter((action) => action.action === 'down' && action.key !== 'Shift')
        .map((action) => action.key);
      presses.forEach((press, index) => {
        if (presses[index + 1] === 'Backspace') {
          const meant = presses[index + 2] ?? '';
          slips += 1;
          expect(azerty[meant] ?? '', `${press} for ${meant}`).toContain(press);
        }
      });
      expect(replay(plan, frenchLayout).typed).toBe(sentence);
    }
    expect(slips).toBeGreaterThan(10);
    // A keyboard that cannot say where a key's neighbours are makes no typos.
    const unknown = (key: string): KeyLevels => {
      const { shift, altGr, onLayout, keycode, compose } = usLayout(key);
      return { shift, altGr, onLayout, keycode, compose };
    };
    expect(planTyping(sentence, unknown, clumsy, stream('azerty'), { typos: true }).typos).toBe(0);
  });

  it('types a line break as one Enter, also where it is CR LF (typing-02)', () => {
    // A carriage return and a line feed were two Enters: a text field got
    // an empty line the text does not have.
    const plan = planTyping('eins\r\nzwei\rdrei\nvier\r\n', usLayout, profile, stream('lines'), {
      typos: false,
    });
    const presses = plan.actions
      .filter((action) => action.action === 'down')
      .map((action) => action.key);
    expect(presses.filter((key) => key === 'Enter')).toHaveLength(4);
    expect(presses.join('')).toBe('einsEnterzweiEnterdreiEntervierEnter');
  });

  it('types a capital the layout lacks with Shift, on its small letter’s key (F244)', () => {
    const lent = (key: string): KeyLevels =>
      key === 'Ñ' || key === 'ñ'
        ? { shift: key === 'Ñ', altGr: false, onLayout: false, keycode: 250, compose: null }
        : germanLayout(key);
    const plan = planTyping('Ñu ñ', lent, profile, stream('lent-capital'), { typos: false });
    const order = plan.actions.map((action) => `${action.action}:${action.key}`);
    expect(order.indexOf('down:Shift')).toBeLessThan(order.indexOf('down:Ñ'));
    expect(order.indexOf('up:Shift')).toBeGreaterThan(order.indexOf('down:Ñ'));
    expect(order.indexOf('up:Shift')).toBeLessThan(order.indexOf('down:ñ'));
  });

  it('types `^` and the grave accent as their dead key and the space bar (F244)', () => {
    // On the German layout both are dead keys: a typist types the dead key
    // and then a space; they were typed on a lent key.
    const accents = 'x^2 und `ls`';
    for (const each of SEEDS.slice(0, 5)) {
      const plan = planTyping(accents, germanLayout, motorProfile(each), stream('spacing', each), {
        typos: false,
      });
      const presses = plan.actions
        .filter((action) => action.action === 'down' && action.key !== 'Shift')
        .map((action) => action.key);
      expect(presses.filter((key) => key === '^' || key === '`')).toEqual([]);
      expect(presses.filter((key) => key === 'Dead:circumflex')).toHaveLength(1);
      expect(presses.filter((key) => key === 'Dead:grave')).toHaveLength(2);
      const seen = replay(plan, germanLayout);
      expect(seen.whileHeld).toEqual([]);
      expect(seen.typed).toBe(accents);
    }
  });
});

describe('scrolling and dwelling', () => {
  const profile = motorProfile(seed);

  it('turns the wheel a few notches at a time, never much further than is left', () => {
    const random = stream('flicks');
    const flicks = Array.from({ length: 300 }, () => planFlick('down', 4000, 114, profile, random));
    const counts = flicks.map((flick) => flick.gaps.length);
    expect(Math.min(...counts)).toBeGreaterThanOrEqual(1);
    expect(Math.max(...counts)).toBeLessThanOrEqual(6);
    const mean = counts.reduce((sum, value) => sum + value, 0) / counts.length;
    expect(Math.abs(mean - profile.wheel.notches)).toBeLessThan(0.6);
    for (const flick of flicks) {
      expect(flick.gaps[0]).toBe(0);
      for (const gap of flick.gaps.slice(1)) {
        expect(gap).toBeGreaterThanOrEqual(profile.wheel.interval[0]);
        expect(gap).toBeLessThanOrEqual(profile.wheel.interval[1]);
      }
    }
    expect(planFlick('up', 30, 114, profile, random).gaps).toHaveLength(1);
    expect(planFlick('down', 230, 114, profile, random).gaps.length).toBeLessThanOrEqual(3);
  });

  it('rests longer over more text, within bounds', () => {
    const mean = (words: number) => {
      const random = stream(`pause-${words}`);
      const pauses = Array.from({ length: 200 }, () => readingPause(words, profile, random));
      for (const pause of pauses) {
        expect(pause).toBeGreaterThanOrEqual(220);
        expect(pause).toBeLessThanOrEqual(6000);
      }
      return pauses.reduce((sum, value) => sum + value, 0) / pauses.length;
    };
    const few = mean(20);
    const some = mean(60);
    const many = mean(150);
    expect(some).toBeGreaterThan(few * 1.5);
    expect(many).toBeGreaterThan(some * 1.5);
    // Proportional: twice the words is about twice the reading time.
    const reading = (words: number) =>
      (words / profile.reading.wordsPerMinute) * 60_000 * profile.reading.attention;
    expect(
      Math.abs(many - few - (reading(150) - reading(20))) / (reading(150) - reading(20)),
    ).toBeLessThan(0.25);
    expect(readingPause(100_000, profile, stream('long'))).toBe(6000);
  });

  it('scrolls back as often as the persona does', () => {
    const random = stream('back');
    const share =
      Array.from({ length: 2000 }, () => scrollsBack(profile, random)).filter(Boolean).length /
      2000;
    expect(Math.abs(share - profile.reading.scrollBack)).toBeLessThan(0.03);
  });

  it('dwells around six seconds, log-normally, never longer than the cap', () => {
    for (const each of SEEDS.slice(0, 6)) {
      const hand = motorProfile(each);
      const random = stream('dwell', each);
      const dwells = Array.from({ length: 4000 }, () => drawDwell(hand, random)).sort(
        (a, b) => a - b,
      );
      const median = dwells[2000] ?? 0;
      expect(Math.abs(median - hand.dwell.median) / hand.dwell.median).toBeLessThan(0.08);
      expect(dwells.at(-1)).toBeLessThanOrEqual(HUMAN_BOUNDS.dwellCapMs);
      expect(dwells[0]).toBeGreaterThanOrEqual(600);
      // A long tail to the right, as a log-normal has.
      expect((dwells[3600] ?? 0) - median).toBeGreaterThan(median - (dwells[400] ?? 0));
    }
  });
});

describe('the pace of a flow', () => {
  it('gives every persona a tempo of its own, always the same, and leaves its hand alone', () => {
    const [quickest, slowest] = HUMAN_BOUNDS.thinkingFactor;
    const medians = SEEDS.map((each) => tempo(each).thinking.median);
    for (const [index, each] of SEEDS.entries()) {
      expect(tempo(each)).toEqual(tempo(each));
      expect(medians[index]).toBeGreaterThanOrEqual(HUMAN_BOUNDS.thinkingBaseMs * quickest);
      expect(medians[index]).toBeLessThanOrEqual(HUMAN_BOUNDS.thinkingBaseMs * slowest);
    }
    // Quick ones and slow ones: the twenty are spread over most of the range.
    expect(new Set(medians).size).toBeGreaterThan(15);
    expect(Math.max(...medians) - Math.min(...medians)).toBeGreaterThan(
      HUMAN_BOUNDS.thinkingBaseMs * (slowest - quickest) * 0.6,
    );
    // The tempo has a stream of its own: the motor profile and its id stay what they were.
    expect(TEMPO_LABEL).toBe('tempo-v1');
    expect(TEMPO_LABEL).not.toBe(MOTOR_PROFILE_LABEL);
    expect(DEFAULT_TEMPO.thinking.median).toBe(HUMAN_BOUNDS.thinkingBaseMs);
  });

  it('thinks around its own median, never outside the bounds, and hardly ever as long as the time before', () => {
    const [shortest, longest] = HUMAN_BOUNDS.thinkingMs;
    for (const each of SEEDS.slice(0, 6)) {
      const own = tempo(each);
      const random = stream('thinking', each);
      const drawn = Array.from({ length: 4000 }, () => drawThinking(own, random));
      const times = [...drawn].sort((a, b) => a - b);
      expect(times[0]).toBeGreaterThanOrEqual(shortest);
      expect(times.at(-1)).toBeLessThanOrEqual(longest);
      expect(Math.abs((times[2000] ?? 0) - own.thinking.median) / own.thinking.median).toBeLessThan(
        0.08,
      );
      // A long tail to the right, and nothing piled up at either bound.
      expect((times[3600] ?? 0) - (times[2000] ?? 0)).toBeGreaterThan(
        (times[2000] ?? 0) - (times[400] ?? 0),
      );
      expect(times.filter((time) => time === shortest || time === longest).length).toBeLessThan(4);
      expect(drawn.filter((time, index) => time === drawn[index - 1]).length).toBeLessThan(40);
    }
    // Bounds no draw can meet end in the nearest bound, not in a loop.
    const impossible = { thinking: { median: 1_000_000, sigma: 0.01 } };
    expect(drawThinking(impossible, stream('thinking'))).toBe(longest);
    expect(drawThinking({ thinking: { median: 1, sigma: 0.01 } }, stream('thinking'))).toBe(
      shortest,
    );
  });

  it('looks at an empty tab for a moment of its own, never outside the bounds (F280)', () => {
    const [shortest, longest] = HUMAN_BOUNDS.emptyTabMs;
    const medians = SEEDS.slice(0, 6).map((each) => {
      const draw = () => {
        const random = stream(EMPTY_TAB_LABEL, each);
        return Array.from({ length: 2000 }, () => drawEmptyTabLook(tempo(each), random));
      };
      const drawn = draw();
      expect(draw()).toEqual(drawn);
      const times = [...drawn].sort((a, b) => a - b);
      expect(times[0]).toBeGreaterThanOrEqual(shortest);
      expect(times.at(-1)).toBeLessThanOrEqual(longest);
      // Nothing piles up at either bound.
      expect(times.filter((time) => time === shortest || time === longest).length).toBeLessThan(20);
      return times[1000] ?? 0;
    });
    expect(Math.max(...medians) - Math.min(...medians)).toBeGreaterThan(200);
  });

  it('draws a dwell around the median it is given, and again when it falls below the floor', () => {
    const hand = motorProfile(seed);
    const draw = (pace: { median: number | null; floor: number }, count = 4000) => {
      const random = stream('paced-dwell');
      return Array.from({ length: count }, () => drawPacedDwell(pace, hand, random)).sort(
        (a, b) => a - b,
      );
    };
    const free = draw({ median: 5000, floor: 0 });
    expect(Math.abs((free[2000] ?? 0) - 5000) / 5000).toBeLessThan(0.05);
    // The 95th percentile is twice the median.
    expect(Math.abs((free[3800] ?? 0) - 10_000) / 10_000).toBeLessThan(0.08);
    expect(PACED_DWELL_SIGMA).toBeCloseTo(0.4214, 3);
    const floored = draw({ median: 5000, floor: 4000 });
    expect(floored[0]).toBeGreaterThanOrEqual(4000);
    expect(floored.filter((dwell) => dwell === 4000).length).toBeLessThan(8);
    // Without a median it is the persona's own dwell, capped as ever.
    const own = draw({ median: null, floor: 0 });
    expect(Math.abs((own[2000] ?? 0) - hand.dwell.median) / hand.dwell.median).toBeLessThan(0.08);
    expect(own.at(-1)).toBeLessThanOrEqual(HUMAN_BOUNDS.dwellCapMs);
    // A floor above the cap is never reached by a draw: it is used itself.
    expect(new Set(draw({ median: null, floor: 60_000 }, 5))).toEqual(new Set([60_000]));
    expect(new Set(draw({ median: 0, floor: 0 }, 5))).toEqual(new Set([0]));
    expect(MAX_REDRAWS).toBe(64);
  });
});

/**
 * A mouse, a keyboard and a clock that only write down what was asked of
 * them. `dark` is a spell of the rig's time, from its start, in which the
 * page draws nothing: the wheel turned then moves no page. `glideMs` is
 * how long the page takes to get where a notch sent it, as a browser's
 * smooth scrolling glides there (0: at once).
 */
function rig(
  options: {
    scrollHeight?: number;
    boxes?: Record<string, Box>;
    /** What is seen of an element in place of all of its box, at a time of the rig's; nothing for that. */
    look?: (seen: ElementLook | null, elapsed: number, at: Point | null) => ElementLook | undefined;
    notchPx?: number;
    dark?: readonly [number, number];
    glideMs?: number;
    /** A key whose press the device refuses, or `prepare` to refuse the lending. */
    refuse?: string;
    /** The keyboard's layout (US by default). */
    layout?: (key: string) => KeyLevels;
    /** Told of every key pressed, after the press. */
    onKey?: (key: string) => void;
    /** Told of every key about to be pressed, as the device waits for its keyboard. */
    beforeKey?: (key: string) => void;
    /** Told of every key let up, after the release. */
    onKeyUp?: (key: string) => void;
    /** How long a key's release takes to reach the display, in ms (a busy machine). */
    keyUpTakes?: (key: string) => number;
    /** The persona whose hand it is. */
    hand?: string;
    /** What is in front of the page (F280). */
    cover?: Cover;
    /** What hears the page's keys (F282). */
    ear?: KeyEar;
    /** Until when, from the rig's start, the browser gives the page no input (F421). */
    heldUntil?: number;
    /** The box the page scrolls in, its document standing still (F530). */
    inBox?: Box;
    /** Whether something else takes the wheel at a point of the window (F530). */
    taken?: (at: Point) => boolean;
    /** Told of every rest, after it. */
    slept?: () => void;
    /** Whether something is in front of the page as the button is to go down. */
    refusesPress?: () => boolean;
    /** What the page says of a press: that it hit, unless said. */
    press?: (ask: PressAsk) => Promise<boolean | null> | undefined;
    /** Whether the browser has asked for the next page. */
    goesOn?: () => boolean;
    /** Where the mouse rests on the screen when the hand begins. */
    pointer?: Point;
    /** The browser's own window to choose a file in (F443). */
    inTheWay?: InTheWay;
  } = {},
) {
  const log: string[] = [];
  const paints: number[] = [];
  let now = 1000;
  const dark = options.dark;
  const drawing = () => dark === undefined || now - 1000 < dark[0] || now - 1000 >= dark[1];
  let pointer: Point = options.pointer ?? { x: 960, y: 540 };
  // Where the wheel sent the page, and where it was when the last notch
  // came: the page shows a point between the two until the glide is over.
  let target = 0;
  let glideFrom = 0;
  let glideStart = 0;
  const glideMs = options.glideMs ?? 0;
  const shown = () => {
    const done = glideMs === 0 ? 1 : Math.min(1, (now - glideStart) / glideMs);
    return Math.round(glideFrom + (target - glideFrom) * done);
  };
  const viewport = { width: 1200, height: 800 };
  const { inBox } = options;
  const reaches = ({ x, y }: Point) =>
    options.taken?.({ x, y }) !== true &&
    (inBox === undefined ||
      (x > inBox.x && x < inBox.x + inBox.width && y > inBox.y && y < inBox.y + inBox.height));
  const scrollHeight = options.scrollHeight ?? 4000;
  const notch = options.notchPx ?? 114;
  const boxes = options.boxes ?? {};
  const clock: Clock = {
    now: () => now,
    sleep: (ms) => {
      now += ms;
      options.slept?.();
      return Promise.resolve();
    },
  };
  const device: InputDevice = {
    screen: { width: 1920, height: 1080 },
    pointerPosition: () => Promise.resolve(pointer),
    pointerMove: (x, y) => {
      pointer = { x, y };
      log.push(`move ${x},${y} @${Math.round(now)}`);
      return Promise.resolve();
    },
    buttonDown: (button) => {
      if (options.refusesPress?.() === true) {
        return Promise.reject(new InputCovered('behind another'));
      }
      log.push(`down ${button} @${Math.round(now)}`);
      return Promise.resolve();
    },
    buttonUp: (button) => {
      log.push(`up ${button} @${Math.round(now)}`);
      return Promise.resolve();
    },
    inTheWay: options.inTheWay,
    wheelNotch: (direction) => {
      if (drawing() && reaches({ x: pointer.x, y: pointer.y - 90 })) {
        glideFrom = shown();
        glideStart = now;
        target = Math.max(
          0,
          Math.min(
            scrollHeight - viewport.height,
            target + (direction === 'down' ? notch : -notch),
          ),
        );
      }
      log.push(`wheel ${direction}`);
      return Promise.resolve();
    },
    levelsOf: options.layout ?? usLayout,
    prepare: (text) => {
      log.push(`prepare ${text} @${Math.round(now)}`);
      return options.refuse === 'prepare'
        ? Promise.reject(new Error('the display refused the lending'))
        : Promise.resolve({ characters: [text] });
    },
    unprepare: (lending) => {
      log.push(`unprepare @${Math.round(now)} of ${lending.characters.join('')}`);
      return Promise.resolve();
    },
    keyDown: (key, covered) => {
      options.beforeKey?.(key);
      if (covered?.() === true) {
        log.push(`covered ${key}`);
        return Promise.reject(new InputCovered('behind another'));
      }
      if (key === options.refuse) {
        return Promise.reject(new Error(`the display refused ${key}`));
      }
      log.push(`key ${key}`);
      options.onKey?.(key);
      return Promise.resolve();
    },
    keyUp: (key) => {
      now += options.keyUpTakes?.(key) ?? 0;
      log.push(`keyup ${key}`);
      options.onKeyUp?.(key);
      return Promise.resolve();
    },
    flush: () => Promise.resolve(),
    close: () => Promise.resolve(),
  };
  const metrics = (): SurfaceMetrics => ({
    origin: { x: 0, y: 90 },
    viewport,
    ...(inBox === undefined
      ? { scrollY: shown(), scrollHeight }
      : {
          scrollY: 0,
          scrollHeight: viewport.height,
          box: { over: inBox, at: shown(), end: scrollHeight - viewport.height },
        }),
  });
  const surface: PageSurface = {
    metrics: () => Promise.resolve(metrics()),
    wheelReaches: (points) => Promise.resolve(points.map(reaches)),
    visibleWords: () => Promise.resolve(180),
    boxOf: (selector) => {
      const box = boxes[selector];
      return Promise.resolve(box === undefined ? null : { ...box, y: box.y - shown() });
    },
    look: (selector, at) => {
      const box = boxes[selector];
      const seen = seenLook(
        box === undefined ? null : { ...box, y: box.y - shown() },
        at,
        viewport,
      );
      return Promise.resolve(options.look?.(seen, now - 1000, at) ?? seen);
    },
    press: (ask) => options.press?.(ask) ?? Promise.resolve(ask === 'hear' ? false : null),
    ...(options.goesOn === undefined ? {} : { goesOn: options.goesOn }),
    painted: (limitMs) => {
      // Two frames of 16 ms, after the dark spell when they fall into it.
      let ready = now + 33;
      if (dark !== undefined && now - 1000 < dark[1] && ready - 1000 > dark[0]) {
        ready = Math.max(ready, 1000 + dark[1] + 33);
      }
      const drawn = ready - now <= limitMs;
      now = drawn ? ready : now + limitMs;
      paints.push(now - 1000);
      return Promise.resolve(drawn);
    },
    ...(options.heldUntil === undefined
      ? {}
      : {
          heeded: () => {
            now = Math.max(now, 1000 + (options.heldUntil ?? 0));
            return Promise.resolve();
          },
        }),
  };
  const human = new Human({
    device,
    surface,
    profile: motorProfile(options.hand ?? seed),
    random: stream('behavior:rig'),
    clock,
    ...(options.cover === undefined ? {} : { cover: options.cover }),
    ...(options.ear === undefined ? {} : { ear: options.ear }),
  });
  return {
    human,
    log,
    paints,
    pointer: () => pointer,
    scrollY: shown,
    elapsed: () => now - 1000,
    place: (point: Point) => {
      pointer = point;
    },
  };
}

describe('a hand that goes to what a person sees (F526, F527)', () => {
  const go = { x: 300, y: 300, width: 140, height: 70 };
  const boxes = { '#go': go };
  const none = Array.from({ length: PARTS * PARTS }, () => false);
  /** Where the pointer was as the button went down, in the window; `null` where it did not. */
  const pressedAt = (log: readonly string[]) => {
    const down = log.findIndex((line) => line.startsWith('down'));
    const move = log.slice(0, Math.max(0, down)).findLast((line) => line.startsWith('move'));
    const [x = 0, y = 0] = move?.split(' ')[1]?.split(',').map(Number) ?? [];
    return down < 0 ? null : { x, y: y - 90 };
  };
  const inside = (at: Point | null, box: Box) =>
    at !== null &&
    at.x >= box.x &&
    at.x <= box.x + box.width &&
    at.y >= box.y &&
    at.y <= box.y + box.height;

  it('goes from row to row of a menu without leaving it, until a wheel turned (F699)', async () => {
    const row = (nth: number): Box => ({ x: 900 - nth * 200, y: 200, width: 200, height: 14 });
    const rows = { '#a': row(0), '#b': row(1), '#l': { ...row(2), width: 80 } };
    let off = 0;
    for (const hand of SEEDS) {
      const { human, log } = rig({ boxes: rows, hand });
      const moves = () =>
        log
          .filter((line) => line.startsWith('move'))
          .map((line) => (line.split(' ')[1] ?? '').split(',').map(Number));
      await human.hover('#a', 9000);
      const before = moves().length;
      await human.hover('#b', 9000);
      await human.click('#l', 9000);
      const ys = moves()
        .slice(before)
        .map(([, y = 0]) => y - 90);
      expect(ys.filter((y) => y < 200 || y >= 214)).toEqual([]);
      // What the pointer rested on is not there any more.
      const other = rig({ boxes: rows, hand });
      await other.human.hover('#a', 9000);
      other.human.onNewPage();
      const from = other.log.length;
      await other.human.hover('#b', 9000);
      off += other.log
        .slice(from)
        .filter((line) => line.startsWith('move'))
        .filter((line) => {
          const y = Number(/,(\d+)/.exec(line)?.[1]) - 90;
          return y < 200 || y >= 214;
        }).length;
    }
    expect(off).toBeGreaterThan(0);
  });

  it('goes along the row that opened a menu first, and down in the menu then (F699)', async () => {
    const row = { x: 900, y: 200, width: 200, height: 14 };
    const menu = { box: { x: 700, y: 200, width: 200, height: 210 }, level: { ...row, x: 700 } };
    const rows = { '#a': row, '#r': { ...row, x: 700, y: 382 } };
    let off = 0;
    for (const hand of SEEDS) {
      /** What is of the row, or of the menu, is where that stays open. */
      const left = async (seen: boolean, rests: boolean) => {
        const { human, log } = rig({
          boxes: rows,
          hand,
          look: (look) => (look === null || !seen ? undefined : { ...look, menu }),
        });
        await human.hover('#a', 9000);
        if (!rests) {
          human.onNewPage();
        }
        const [from, { moves }] = [log.length, { ...human.counts }];
        await human.click('#r', 9000);
        expect(human.counts.moves - moves).toBe(seen && rests ? 2 : 1);
        return log
          .slice(from)
          .filter((line) => line.startsWith('move'))
          .map((line) => (line.split(' ')[1] ?? '').split(',').map(Number))
          .filter(([x = 0, y = 0]) => !inside({ x, y: y - 90 }, x < 900 ? menu.box : row)).length;
      };
      expect(await left(true, true)).toBe(0);
      off += Math.min(await left(false, true), await left(true, false));
    }
    expect(off).toBeGreaterThan(0);
  });

  it('waits for what lies over an element to go, with the pointer there, and presses then', async () => {
    const { human, log, elapsed } = rig({
      boxes,
      look: (seen, at) =>
        seen === null || at > 4000
          ? undefined
          : { ...seen, takes: none, cover: 'div#banner', on: false },
    });
    await human.click('#go', 31_000);
    expect(elapsed()).toBeGreaterThan(4000);
    expect(elapsed()).toBeLessThan(7000);
    expect(inside(pressedAt(log), go)).toBe(true);
    expect(log.filter((line) => line.startsWith('down'))).toHaveLength(1);
  });

  it('presses nothing that lies over an element, and names it once the time is over', async () => {
    const { human, log, elapsed } = rig({
      boxes,
      look: (seen) =>
        seen === null ? undefined : { ...seen, takes: none, cover: 'div#banner', on: false },
    });
    await expect(human.click('#go', 6000)).rejects.toMatchObject({
      reason: 'element_covered',
      message: '#go is covered by <div#banner>',
    });
    expect(elapsed()).toBeGreaterThanOrEqual(5000);
    expect(elapsed()).toBeLessThan(7000);
    expect(pressedAt(log)).toBeNull();
    // Without a time to wait it fails after the one look.
    await expect(human.click('#go')).rejects.toMatchObject({ reason: 'element_covered' });
  });

  describe('where the page does not feel the pointer come (F636, F637)', () => {
    /** A page under something of the browser's own, which goes at the `closes`-th Escape, or that hears the key itself. */
    const under = (
      options: {
        closes?: number;
        hears?: boolean;
        framed?: boolean;
        untold?: boolean;
        elsewhere?: boolean;
        late?: number;
        through?: boolean;
      } = {},
    ) => {
      const {
        closes = 1,
        hears = false,
        framed = false,
        untold = true,
        elsewhere = false,
        late,
        through = false,
      } = options;
      let escapes = 0;
      const bench = rig({
        boxes,
        look: (seen, elapsed) =>
          seen === null
            ? undefined
            : {
                ...seen,
                on: seen.on && !through,
                through: seen.on && through,
                felt: late === undefined ? escapes >= closes : elapsed > late,
                keys: framed ? null : hears ? escapes : 0,
              },
        onKey: () => (escapes += 1),
        cover: {
          on: () => false,
          lifted: () => Promise.resolve(),
          random: () => stream('empty-tab:rig'),
          elsewhere: () => Promise.resolve(elsewhere),
          untold: () => untold,
        },
      });
      return { ...bench, escapes: () => escapes };
    };
    const over = {
      reason: 'browser_over',
      message: "a window or a question of the browser's own lies over #go",
    };

    it.each([1, 2])('closes with Escape what goes at the press %i, and clicks', async (closes) => {
      const { human, log, escapes } = under({ closes });
      await human.click('#go', 31_000);
      expect(escapes()).toBe(closes);
      expect(inside(pressedAt(log), go)).toBe(true);
      const keys = log.filter((line) => /^(key|keyup|down) /.test(line));
      expect(keys.slice(0, 2)).toEqual(['key Escape', 'keyup Escape']);
      expect(keys.at(-1)).toMatch(/^down /);
    });

    it('closes it too where the hand points at an element its card draws over (F669)', async () => {
      const { human, log, pointer, escapes } = under({ through: true });
      await human.hover('#go', 31_000);
      expect(escapes()).toBe(1);
      expect(inside({ x: pointer().x, y: pointer().y - 90 }, go)).toBe(true);
      expect(pressedAt(log)).toBeNull();
    });

    it('presses it twice at most, and says what lies there', async () => {
      const { human, log, escapes } = under({ closes: 9 });
      await expect(human.click('#go', 61_000)).rejects.toMatchObject(over);
      expect(escapes()).toBe(2);
      expect(pressedAt(log)).toBeNull();
    });

    it.each([
      ['the page was given the first', { hears: true }],
      ['a frame may have been given the first', { framed: true }],
    ])('presses it no second time where %s', async (_what, options) => {
      const { human, log, escapes } = under({ closes: 9, ...options });
      await expect(human.hover('#go', 61_000)).rejects.toMatchObject(over);
      expect(escapes()).toBe(1);
      expect(pressedAt(log)).toBeNull();
    });

    it('presses none once the time of the step is over', async () => {
      const { human, escapes } = under({ closes: 9 });
      await expect(human.click('#go', 1500)).rejects.toMatchObject(over);
      expect(escapes()).toBe(0);
    });

    it('presses none where the page only says it late', async () => {
      for (const late of [1500, 3000]) {
        const { human, log, escapes } = under({ late });
        await human.click('#go', 31_000);
        expect(escapes()).toBe(0);
        expect(inside(pressedAt(log), go)).toBe(true);
      }
    });

    it.each([
      ['the browser tells of all it opens', { untold: false }],
      ['another tab has the keys', { elsewhere: true }],
    ])('presses none where %s', async (_what, options) => {
      const { human, log, escapes } = under({ closes: 9, ...options });
      await human.click('#go', 31_000);
      expect(escapes()).toBe(0);
      expect(inside(pressedAt(log), go)).toBe(true);
    });
  });

  describe('what the page says of a press (F700, F736)', () => {
    const presses = ({ log }: { log: string[] }) =>
      log.filter((line) => line.startsWith('down')).length;
    /** A page that answers with the release, or `late` ms after it; `null`: never. `asks`: what it was asked, and after how many releases. */
    const page = (
      slides: number,
      {
        late = 0,
        here = () => Promise.resolve(true),
        goesOn = false,
        removed = false,
        busy = false,
      }: {
        late?: number | null;
        here?: () => Promise<boolean>;
        goesOn?: boolean;
        removed?: boolean;
        busy?: boolean;
      } = {},
    ) => {
      const asks: string[] = [];
      let told: ((slid: boolean) => void) | null = null;
      let before = 0;
      const ups = () => made.log.filter((line) => line.startsWith('up'));
      const tell = () => {
        const at = Number(ups().at(-1)?.split('@')[1]);
        const up = ups().length > before;
        if (told !== null && up && late !== null && made.elapsed() + 1000 >= at + late) {
          told(ups().length <= slides);
          told = null;
        }
      };
      const shown: Record<string, Box> = { ...boxes };
      const made: ReturnType<typeof rig> = rig({
        boxes: shown,
        goesOn: () => goesOn,
        slept: tell,
        press: (ask) => {
          asks.push(`${ask} ${String(ups().length)}`);
          if (ask === 'here') {
            if (removed) {
              delete shown['#go'];
            }
            return here();
          }
          if (ask === 'hear') {
            before = ups().length;
          } else if (ask === 'end') {
            told?.(false);
            told = null;
          }
          return ask === 'hear'
            ? new Promise((resolve) => {
                told = resolve;
              })
            : busy
              ? new Promise(() => undefined)
              : Promise.resolve(null);
        },
      });
      return { ...made, asks };
    };

    it('presses again where the element slid away under the button, and says so where it always does', async () => {
      const twice = page(2);
      await twice.human.click('#go', 31_000);
      expect(presses(twice)).toBe(3);
      const steady = page(0);
      await steady.human.click('#go', 31_000);
      expect(presses(steady)).toBe(1);
      // Asked before the button goes down, and nothing after it.
      expect(steady.asks).toEqual(['hear 0']);
      const never = page(Infinity);
      await expect(never.human.click('#go', 6000)).rejects.toMatchObject({
        reason: 'element_not_reachable',
        message: '#go did not stay where it was',
      });
      expect(presses(never)).toBeGreaterThan(1);
      expect(never.elapsed()).toBeLessThan(9000);
      // Without a time to wait it is pressed once.
      const once = page(Infinity);
      await expect(once.human.click('#go')).rejects.toMatchObject({
        reason: 'element_not_reachable',
      });
      expect(presses(once)).toBe(1);
    });

    it('waits for a release the page hears late, and not for one it never hears', async () => {
      const late = page(1, { late: 200 });
      await late.human.click('#go', 31_000);
      expect(presses(late)).toBe(2);
      expect(late.asks).toEqual(['hear 0', 'heard 1', 'here 1', 'hear 1', 'heard 2']);
      const never = page(1, { late: null });
      await never.human.click('#go', 31_000);
      expect(presses(never)).toBe(1);
      expect(never.asks).toEqual(['hear 0', 'heard 1', 'end 1']);
      const up = Number(never.log.find((line) => line.startsWith('up'))?.split('@')[1]) - 1000;
      expect(never.elapsed() - up).toBeLessThan(400);
    });

    it('does not press again on a page that went on by itself, or is on its way', async () => {
      const left = page(1, { here: () => Promise.resolve(false) });
      await left.human.click('#go', 31_000);
      expect(presses(left)).toBe(1);
      const leaving = page(1, { here: () => new Promise(() => undefined), goesOn: true });
      await leaving.human.click('#go', 31_000);
      expect(presses(leaving)).toBe(1);
    });

    it('waits for a page that is only busy where asked to, and says how long; not for one that has asked for another (F739)', async () => {
      const busy = page(1, { late: 3000, busy: true });
      await busy.human.click('#go', 31_000, false, 5000);
      expect(presses(busy)).toBe(2);
      // One that hit says how much later than after a second it was told so.
      const hit = page(0, { late: 3000, busy: true });
      const over = await hit.human.click('#go', 31_000, false, 5000);
      expect(presses(hit)).toBe(1);
      expect(over).toBeGreaterThanOrEqual(1990);
      expect(over).toBeLessThan(2100);
      expect(await page(0, { late: 600, busy: true }).human.click('#go', 31_000, false, 5000)).toBe(
        0,
      );
      const leaving = page(1, { late: 3000, busy: true, goesOn: true });
      await leaving.human.click('#go', 31_000, false, 5000);
      expect(presses(leaving)).toBe(1);
      const frozen = page(1, { late: null, busy: true });
      await frozen.human.click('#go', 31_000, false, 5000);
      expect(presses(frozen)).toBe(1);
      expect(frozen.elapsed()).toBeLessThan(8000);
      // Before a text or a choice it has its second, as ever.
      const field = page(0, { late: 3000, busy: true });
      expect(await field.human.click('#go', 31_000, true)).toBeLessThan(50);
      expect(field.elapsed()).toBeLessThan(hit.elapsed() - 1500);
    });

    it('presses again on a page that asked for another and stays after all (F739)', async () => {
      let asked: number | null = null;
      const stays: ReturnType<typeof page> = page(1, {
        goesOn: true,
        here: () => {
          asked ??= stays.elapsed();
          return new Promise((resolve) => {
            const look = () => {
              if (stays.elapsed() - (asked ?? 0) >= 4000) resolve(true);
              else void Promise.resolve().then(look);
            };
            look();
          });
        },
      });
      await stays.human.click('#go', 31_000);
      expect(presses(stays)).toBe(2);
      // No answer at all: it went on, and the step does not wait out its time.
      const hangs = page(1, { goesOn: true, here: () => new Promise(() => undefined) });
      await hangs.human.click('#go', 31_000);
      expect(presses(hangs)).toBe(1);
      expect(hangs.elapsed()).toBeLessThan(10_000);
    });

    it('takes no press for one where the element slid away and is gone, or the page is busy after it', async () => {
      const removed = page(1, { removed: true });
      await expect(removed.human.click('#go', 6000)).rejects.toMatchObject({
        reason: 'element_not_found',
      });
      const busy = page(1, { here: () => new Promise(() => undefined) });
      await busy.human.click('#go', 31_000);
      expect(presses(busy)).toBe(2);
      const failing = page(1, { here: () => Promise.reject(new Error('no answer')) });
      await failing.human.click('#go', 31_000);
      expect(presses(failing)).toBe(2);
    });

    it('has the page listen no more where something came in front as the button went down', async () => {
      const asks: string[] = [];
      let covered = true;
      const { human, log } = rig({
        boxes,
        refusesPress: () => {
          const was = covered;
          covered = false;
          return was;
        },
        press: (ask) => {
          asks.push(ask);
          return undefined;
        },
      });
      await human.click('#go', 31_000);
      expect(log.filter((line) => line.startsWith('down'))).toHaveLength(1);
      expect(asks).toEqual(['hear', 'end', 'hear']);
    });
  });

  it('waits for a control that is disabled, and presses nothing where it stays so (F545)', async () => {
    const until = (enabled: number) =>
      rig({
        boxes,
        look: (seen, at) =>
          seen === null || at > enabled ? undefined : { ...seen, disabled: true },
      });
    const soon = until(4000);
    await soon.human.click('#go', 31_000);
    expect(soon.elapsed()).toBeGreaterThan(4000);
    expect(inside(pressedAt(soon.log), go)).toBe(true);
    const never = until(Infinity);
    await expect(never.human.click('#go', 6000)).rejects.toMatchObject({
      reason: 'element_disabled',
      message: '#go is disabled',
    });
    // The hand stays where it is meanwhile; one that only points goes there.
    expect(never.log.filter((line) => line.startsWith('move'))).toEqual([]);
    await never.human.hover('#go', 9000);
    expect(never.log.filter((line) => line.startsWith('move'))).not.toEqual([]);
  });

  it('waits for a link or a button no press reaches, and presses nothing where it stays so', async () => {
    const until = (ready: number) =>
      rig({
        boxes,
        look: (seen, at) =>
          seen === null || at > ready ? undefined : { ...seen, unpressed: true },
      });
    const soon = until(4000);
    await soon.human.click('#go', 31_000);
    expect(soon.elapsed()).toBeGreaterThan(4000);
    expect(inside(pressedAt(soon.log), go)).toBe(true);
    const never = until(Infinity);
    await expect(never.human.click('#go', 6000)).rejects.toMatchObject({
      reason: 'element_disabled',
      message:
        '#go takes no press: a press there goes to what lies behind it (pointer-events: none)',
    });
    expect(pressedAt(never.log)).toBeNull();
    await never.human.hover('#go', 9000);
    expect(never.log.filter((line) => line.startsWith('move'))).not.toEqual([]);
  });

  it('clicks the first part of a date’s field where it is to type there, and its middle otherwise (F544)', async () => {
    const wide = { x: 300, y: 300, width: 200, height: 30 };
    const first = { x: 306, y: 300, width: 15, height: 30 };
    const at = async (types: boolean) => {
      const { human, log } = rig({
        boxes: { '#on': wide },
        look: (seen) => (seen === null ? undefined : { ...seen, first }),
      });
      await human.click('#on', 31_000, types);
      return pressedAt(log);
    };
    expect(inside(await at(true), first)).toBe(true);
    expect(inside(await at(false), first)).toBe(false);
  });

  it('asks no page for the key that shuts a field’s own window (F544)', async () => {
    let begun = 0;
    const ear: KeyEar = {
      begin: () => {
        begun += 1;
        return Promise.resolve({
          heard: () =>
            Promise.resolve({ is: 'heard', count: 0, moved: false, changed: false } as const),
          end: () => undefined,
        });
      },
    };
    // A tab may be in front unsaid (F531): a key the page did not hear fails.
    const cover: Cover = {
      on: () => false,
      lifted: () => Promise.resolve(),
      random: () => stream('empty-tab:picker'),
      mayBe: () => true,
    };
    const keys: string[] = [];
    const { human } = rig({ ear, cover, onKey: (key) => keys.push(key) });
    await human.shutPicker();
    expect([keys, begun]).toEqual([['Escape'], 0]);
    await expect(human.press('Escape')).rejects.toMatchObject({ reason: 'unheard' });
  });

  it('asks for no letter of a key pressed as a command (F529)', async () => {
    const asked: (string | null)[][] = [];
    const cover: Cover = {
      on: () => false,
      lifted: () => Promise.resolve(),
      random: () => stream('empty-tab:command'),
    };
    const { human } = rig({
      cover,
      ear: {
        begin: () =>
          Promise.resolve({
            heard: (sent) => {
              asked.push([...sent]);
              return Promise.resolve({
                is: 'heard',
                count: sent.length,
                moved: false,
                changed: false,
              });
            },
            end: () => undefined,
          }),
      },
    });
    await human.chord(['Control'], 'a');
    await human.chord(['Shift'], 'a');
    expect(asked).toEqual([
      ['Control', 'Control+a'],
      ['Shift', null],
    ]);
  });

  it('takes a wrong key back only where the field took it (F532)', async () => {
    const text = 'the quick brown fox jumps over the lazy dog '.repeat(20);
    for (const takes of [true, false]) {
      const keys: string[] = [];
      const { human } = rig({
        onKey: (key) => keys.push(key),
        ear: {
          begin: () =>
            Promise.resolve({
              heard: (sent) =>
                Promise.resolve({ is: 'heard', count: sent.length, moved: false, changed: false }),
              slip: () => Promise.resolve(() => Promise.resolve(takes)),
              end: () => undefined,
            }),
        },
      });
      await human.type(text, { typos: true });
      const letters = keys.filter((key) => key !== 'Shift');
      const wrong = human.counts.typos;
      expect(wrong).toBeGreaterThan(2);
      expect(letters.filter((key) => key === 'Backspace')).toHaveLength(takes ? wrong : 0);
      expect(letters).toHaveLength(text.length + (takes ? 2 : 1) * wrong);
    }
  });

  it('lets a letter up in its time while it waits for what a busy page says of a wrong key (F664)', async () => {
    const text = 'the quick brown fox jumps over the lazy dog '.repeat(20);
    for (const busy of [true, false]) {
      const down = new Set<string>();
      /** The letters that were down as the page was asked, and as it answered. */
      const asked: string[][] = [];
      const answered: string[][] = [];
      const letters = () => [...down].filter((key) => key !== 'Shift');
      const { human } = rig({
        onKey: (key) => down.add(key),
        onKeyUp: (key) => down.delete(key),
        ear: {
          begin: () =>
            Promise.resolve({
              heard: (sent) =>
                Promise.resolve({ is: 'heard', count: sent.length, moved: false, changed: false }),
              slip: async () => {
                asked.push(letters());
                if (busy) {
                  await new Promise((resolve) => setTimeout(resolve, 5));
                }
                answered.push(letters());
                return () => Promise.resolve(true);
              },
              end: () => undefined,
            }),
        },
        // A fast typist, whose keys overlap.
        hand: SEEDS[1] ?? seed,
      });
      await human.type(text, { typos: true });
      expect(asked.filter((held) => held.length > 0).length).toBeGreaterThan(0);
      // On a page that answers at once the keys overlap as ever.
      expect(answered).toEqual(busy ? asked.map(() => []) : asked);
      expect(down).toEqual(new Set());
    }
  });

  it('presses where a button takes a press only once the pointer is over it', async () => {
    const { human, log } = rig({
      boxes,
      look: (seen, _elapsed, at) =>
        seen === null || at !== null ? undefined : { ...seen, visible: false, takes: none },
    });
    await human.click('#go');
    expect(inside(pressedAt(log), go)).toBe(true);
  });

  it('points at an element through what its card draws over it, and does not press it there (F669)', async () => {
    const through =
      (from: number) => (seen: ElementLook | null, at: number, asked: Point | null) =>
        seen === null
          ? undefined
          : {
              ...seen,
              takes: none,
              cover: 'div',
              on: false,
              through: asked !== null && at > from,
            };
    // What comes with the pointer may be on its way still.
    for (const from of [0, 4000]) {
      const { human, elapsed, pointer } = rig({ boxes, look: through(from) });
      await human.hover('#go', 9000);
      expect(elapsed()).toBeGreaterThan(from);
      expect(elapsed()).toBeLessThan(from + 3000);
      expect(inside({ x: pointer().x, y: pointer().y - 90 }, go)).toBe(true);
    }
    const pressing = rig({ boxes, look: through(0) });
    await expect(pressing.human.click('#go', 9000)).rejects.toMatchObject({
      reason: 'element_covered',
    });
    expect(pressing.log.some((line) => line.startsWith('down'))).toBe(false);
  });

  it('waits for an element that is not drawn yet, and says so where it never is (F527)', async () => {
    const unseen = (seen: ElementLook | null) =>
      seen === null ? undefined : { ...seen, box: null, shown: null, takes: [], on: false };
    const late = rig({ boxes, look: (seen, at) => (at > 3000 ? undefined : unseen(seen)) });
    await late.human.click('#go', 31_000);
    expect(late.elapsed()).toBeGreaterThan(3000);
    expect(inside(pressedAt(late.log), go)).toBe(true);
    const never = rig({ boxes, look: unseen });
    for (const step of [never.human.shows('#go', 3000), never.human.hover('#go', 3000)]) {
      await expect(step).rejects.toMatchObject({
        reason: 'element_not_shown',
        message: '#go is in the page but not shown',
      });
    }
    expect(never.log.some((line) => line.startsWith('move'))).toBe(false);
    await expect(never.human.click('#other', 3000)).rejects.toMatchObject({
      reason: 'element_not_found',
      message: 'no element matches #other',
    });
  });

  it('goes after an element that moved while it was on its way', async () => {
    const places: Record<string, Box> = { '#go': go };
    const moved = { ...go, y: go.y + 250 };
    let looks = 0;
    const { human, log } = rig({
      boxes: places,
      look: () => {
        looks += 1;
        // An advert came in above it.
        if (looks === 1) places['#go'] = moved;
        return undefined;
      },
    });
    await human.click('#go', 31_000);
    expect(inside(pressedAt(log), moved)).toBe(true);
    expect(log.filter((line) => line.startsWith('down'))).toHaveLength(1);
  });

  it('goes to a part that nothing lies over, spread as on any element', async () => {
    // A bar over the four upper rows of seven.
    const takes = none.map((_, part) => part >= 4 * PARTS);
    const { human, log } = rig({
      boxes,
      look: (all, _elapsed, at) =>
        all === null
          ? undefined
          : {
              ...all,
              takes,
              cover: 'header',
              on: all.on && at !== null && takes[partOf(go, at)] === true,
            },
    });
    const seen = new Set<string>();
    for (let nth = 0; nth < 20; nth += 1) {
      await human.click('#go', 600_000);
      const at = pressedAt(log.splice(0));
      if (at === null) continue; // The pointer was there already.
      expect(takes[partOf(go, at)]).toBe(true);
      seen.add(JSON.stringify(at));
    }
    expect(seen.size).toBeGreaterThan(10);
    expect(partOf(go, { x: 370, y: 335 })).toBe(24);
    expect(boxOfPart(go, 24)).toEqual({ x: 360, y: 330, width: 20, height: 10 });
  });

  it('turns the wheel over the list an element is in, until the list shows it', async () => {
    const list = { x: 200, y: 200, width: 300, height: 200 };
    let turned = 0;
    let overList = true;
    const each = rig({
      boxes,
      look: (seen) => {
        turned = each.log.filter((line) => line.startsWith('wheel down')).length;
        const left = 700 - turned * 100;
        if (seen === null || left <= 0) return undefined;
        const { x, y } = each.pointer();
        overList &&= turned === 0 || inside({ x, y: y - 90 }, list);
        return {
          ...seen,
          box: list,
          y: 300 + left,
          shown: null,
          takes: [],
          on: false,
          inward: { over: list, way: 'down', by: left },
        };
      },
    });
    await each.human.click('#go', 60_000);
    expect(turned).toBeGreaterThanOrEqual(7);
    expect(overList).toBe(true);
    expect(inside(pressedAt(each.log), go)).toBe(true);
  });

  it('turns the box an element is in though a list in it takes the wheel', async () => {
    const list = { x: 200, y: 200, width: 300, height: 200 };
    const beside = { x: 210, y: 390 };
    /** A box with 300 pixels to go, and in it a list with so many, which leaves the place `beside` or none. */
    const nested = (
      leftOfList: number,
      clear: readonly { x: number; y: number }[],
      grows = false,
    ) => {
      let [left, inList, heard] = [300, leftOfList, 0];
      const near = ({ x, y }: { x: number; y: number }) =>
        clear.some((each) => Math.hypot(x - each.x, y - 90 - each.y) < 10);
      const each: ReturnType<typeof rig> = rig({
        boxes,
        // The page itself stands still.
        taken: () => true,
        look: (seen) => {
          const turns = each.log.filter((line) => line.startsWith('wheel down')).length;
          for (; heard < turns; heard += 1) {
            if (near(each.pointer()) || inList === 0) left -= 100;
            else if (inList > 0) inList = grows ? inList : Math.max(0, inList - 100);
            if (grows) inList += heard % 2 === 0 ? 1 : -1;
          }
          if (seen === null || left <= 0) return undefined;
          return {
            ...seen,
            box: list,
            y: 300 + left,
            shown: null,
            takes: [],
            on: false,
            inward: { over: list, way: 'down', by: left, inner: { clear, left: inList } },
          };
        },
      });
      return { ...each, inList: () => inList };
    };
    // It goes off the list, which keeps most of what it has.
    const roomy = nested(5000, [beside]);
    await roomy.human.click('#go', 60_000);
    expect(inside(pressedAt(roomy.log), go)).toBe(true);
    expect(roomy.inList()).toBeGreaterThan(4000);
    // No room beside it: it is turned to its end.
    const full = nested(1500, []);
    await full.human.click('#go', 60_000);
    expect(inside(pressedAt(full.log), go)).toBe(true);
    expect(full.inList()).toBe(0);
    // One that is long, or grows as it is read, is not turned to its end.
    for (const endless of [nested(20_000, []), nested(1500, [], true)]) {
      await expect(endless.human.click('#go', 60_000)).rejects.toMatchObject({
        message: '#go cannot be scrolled into view',
      });
      expect(endless.elapsed()).toBeLessThan(30_000);
    }
    // One that takes the wheel and moves no more is given up.
    const stuck = nested(-1, []);
    await expect(stuck.human.click('#go', 60_000)).rejects.toMatchObject({
      message: '#go cannot be scrolled into view',
    });
  });

  it('gives up on a list that does not move, and on an element beside the window', async () => {
    const list = { x: 200, y: 200, width: 300, height: 200 };
    const still = rig({
      boxes,
      look: (seen) =>
        seen === null
          ? undefined
          : { ...seen, shown: null, takes: [], inward: { over: list, way: 'down', by: 300 } },
    });
    await expect(still.human.click('#go', 60_000)).rejects.toMatchObject({
      reason: 'element_not_reachable',
      message: '#go cannot be scrolled into view',
    });
    const beside = rig({
      boxes,
      look: (seen) =>
        seen === null ? undefined : { ...seen, shown: null, takes: [], beside: 'left' },
    });
    await expect(beside.human.click('#go', 3000)).rejects.toMatchObject({
      reason: 'element_not_reachable',
      message: '#go lies out of sight to the left',
    });
    expect([pressedAt(still.log), pressedAt(beside.log)]).toEqual([null, null]);
  });

  it('brings an element out from under a bar with the wheel before it goes there', async () => {
    const low = { '#go': { ...go, y: 1000 } };
    const { human, log, scrollY } = rig({
      boxes: low,
      look: (seen) =>
        seen === null || (seen.box?.y ?? 0) > 130
          ? undefined
          : {
              ...seen,
              takes: none,
              cover: 'header#top',
              on: false,
              outward: { over: null, way: 'up', by: 300 },
            },
    });
    // The page was left with the element under its head.
    await human.scrollTo(0.3);
    const before = scrollY();
    expect(before).toBeGreaterThan(870);
    await human.click('#go', 200_000);
    expect(scrollY()).toBeLessThan(before);
    expect(log.some((line) => line.startsWith('wheel up'))).toBe(true);
    expect(inside(pressedAt(log), { ...go, y: 1000 - scrollY() })).toBe(true);
  });

  it('looks again where it waited for its page before the button went down', async () => {
    let there = true;
    let gone = false;
    const cover: Cover = {
      on: () => false,
      lifted: () => Promise.resolve(),
      random: () => stream('empty-tab:rig'),
      cleared: () => {
        const was = there;
        there = false;
        gone ||= was;
        return Promise.resolve(was);
      },
    };
    let missed = 0;
    const { human, log } = rig({
      boxes,
      cover,
      look: (seen, _elapsed, at) => {
        if (seen === null || !gone || at === null || missed > 0) return undefined;
        missed += 1;
        return { ...seen, on: false };
      },
    });
    await human.click('#go', 31_000);
    expect(missed).toBe(1);
    expect(log.filter((line) => line.startsWith('down'))).toHaveLength(1);
  });
});

describe('a hand that scrolls to a depth, wherever the page is (F530)', () => {
  const wheel = (log: readonly string[]) => log.filter((line) => line.startsWith('wheel'));
  const way = 6000 - 800;

  it('goes up to a depth above, and to the very top', async () => {
    for (const hand of SEEDS.slice(0, 8)) {
      const { human, log, scrollY } = rig({ scrollHeight: 6000, hand });
      expect(await human.scrollTo(0.9)).toBe('depth');
      const low = scrollY();
      log.length = 0;
      expect(await human.scrollTo(0.4)).toBe('depth');
      expect(scrollY()).toBeLessThan(low);
      expect(Math.abs(scrollY() - way * 0.4)).toBeLessThan(114);
      expect(wheel(log)[0]).toBe('wheel up');
      expect(await human.scrollTo(0)).toBe('depth');
      expect(scrollY()).toBe(0);
    }
  });

  it('does not take back a flick that went past the depth, down or up', async () => {
    // One notch goes further than what counts as there: a hand that turned back would never end.
    for (const hand of SEEDS.slice(0, 8)) {
      const { human, scrollY } = rig({ scrollHeight: 6000, notchPx: 400, hand });
      expect(await human.scrollTo(0.7)).toBe('depth');
      expect(Math.abs(scrollY() - way * 0.7)).toBeLessThan(400);
      expect(await human.scrollTo(0.2)).toBe('depth');
      expect(Math.abs(scrollY() - way * 0.2)).toBeLessThan(400);
      expect(human.counts.notches).toBeLessThan(60);
    }
  });

  it('goes up for no reader who only means to read on', async () => {
    const { human, log } = rig({ scrollHeight: 6000 });
    await human.scrollTo(0.9);
    log.length = 0;
    expect(await human.scrollTo(0.2, Number.POSITIVE_INFINITY, undefined, { upToo: false })).toBe(
      'depth',
    );
    expect(log).toEqual([]);
  });

  it('turns the wheel over the box a page scrolls in, down and up', async () => {
    const inBox = { x: 700, y: 60, width: 480, height: 700 };
    const { human, log, scrollY, pointer } = rig({ scrollHeight: 6000, inBox });
    expect(await human.scrollTo(0.6)).toBe('depth');
    expect(Math.abs(scrollY() - way * 0.6)).toBeLessThan(114);
    expect(pointer().x).toBeGreaterThan(700);
    expect(pointer().x).toBeLessThan(1180);
    expect(human.counts.moves).toBe(1);
    expect(log[0]).toMatch(/^move/);
    expect(await human.scrollTo(0)).toBe('depth');
    expect(scrollY()).toBe(0);
    // The pointer is there already.
    expect(human.counts.moves).toBe(1);
  });

  it('takes the pointer off what took the wheel, once a flick moved nothing', async () => {
    // A box in the middle of the page, over which the mouse comes to rest.
    const taken = ({ x, y }: Point) => x > 150 && x < 1050 && y > 100 && y < 700;
    for (const inBox of [undefined, { x: 0, y: 0, width: 1200, height: 800 }]) {
      const { human, log, scrollY, pointer } = rig({
        scrollHeight: 6000,
        taken,
        ...(inBox === undefined ? {} : { inBox }),
      });
      expect(await human.scrollTo(0.8)).toBe('depth');
      expect(scrollY()).toBeGreaterThan(way * 0.8 - 40);
      expect(taken({ x: pointer().x, y: pointer().y - 90 })).toBe(false);
      expect(human.counts.moves).toBe(2);
      // One flick there, no more.
      const second = log.findLastIndex((line, at) => line.startsWith('move') && at > 0);
      const lost = wheel(log.slice(0, second)).length;
      expect(lost).toBeGreaterThan(0);
      expect(lost).toBeLessThanOrEqual(6);
    }
  });

  it('takes the pointer off what took the wheel on the way to an element beyond it', async () => {
    const taken = ({ x, y }: Point) => x > 150 && x < 1050 && y > 100 && y < 700;
    const go = { x: 300, y: 3000, width: 140, height: 70 };
    for (const inBox of [undefined, { x: 0, y: 0, width: 1200, height: 800 }]) {
      const { human, log, pointer } = rig({
        scrollHeight: 6000,
        boxes: { '#go': go },
        taken,
        ...(inBox === undefined
          ? {}
          : {
              inBox,
              look: (seen) =>
                seen === null || (seen.y > 0 && seen.y < 700)
                  ? undefined
                  : {
                      ...seen,
                      box: inBox,
                      shown: null,
                      takes: [],
                      // Without its scroll bar.
                      inward: { over: { ...inBox, width: 1185 }, way: 'down', by: seen.y - 400 },
                    },
            }),
      });
      await human.click('#go', 200_000);
      expect(human.counts.clicks).toBe(1);
      expect(taken({ x: pointer().x, y: pointer().y - 90 })).toBe(true);
      expect(wheel(log)).not.toEqual([]);
      // The one to the page, the one off the list and the one to the element.
      expect(human.counts.moves).toBe(3);
    }
    // One that nothing lets through is given up on.
    const all = rig({ scrollHeight: 6000, boxes: { '#go': go }, taken: () => true });
    await expect(all.human.click('#go', 200_000)).rejects.toMatchObject({
      reason: 'element_not_reachable',
    });
  });

  it('says that the page goes no further where nothing lets the wheel through', async () => {
    const all = rig({ scrollHeight: 6000, taken: () => true });
    expect(await all.human.scrollTo(0.8)).toBe('page');
    expect(all.human.counts.moves).toBe(1);
    expect(all.human.counts.notches).toBeLessThanOrEqual(12);
    // A page that stands still wherever the wheel is turned is left alone after one place more.
    const still = rig({ scrollHeight: 6000, notchPx: 0, taken: ({ x }) => x > 150 });
    expect(await still.human.scrollTo(0.8)).toBe('page');
    expect(still.human.counts.moves).toBe(2);
    expect(still.human.counts.notches).toBeLessThanOrEqual(18);
  });
});

describe('a hand whose page a tab covers (F280)', () => {
  /** A page that is covered once `covers` says so, until the wait for it is over. */
  const covering = () => {
    const state = { on: false, lifted: 0, log: [] as string[] };
    const cover: { -readonly [name in keyof Cover]: Cover[name] } = {
      on: () => state.on,
      lifted: () => {
        state.on = false;
        state.lifted += 1;
        state.log.push('lifted');
        return Promise.resolve();
      },
      random: () => stream('empty-tab:rig'),
    };
    return { state, cover };
  };

  it('types on once the page is back, with no key held down meanwhile and none lost', async () => {
    const text = 'Hello there, the other stairs are here';
    const held = (log: readonly string[]) => {
      const down = new Set<string>();
      for (const line of log) {
        const [what, key = ''] = line.split(' ');
        if (what === 'key') down.add(key);
        if (what === 'keyup') down.delete(key);
      }
      return [...down];
    };
    // The hand that lets its keys up the latest, after the next went down.
    const late = (each: string) => {
      const { hold, interval } = motorProfile(each).typing;
      return hold - interval;
    };
    const hand = SEEDS.reduce((best, each) => (late(each) > late(best) ? each : best));
    let overlaps = 0;
    for (let nth = 1; nth <= text.length; nth += 1) {
      const { state, cover } = covering();
      const at: number[] = [];
      const { human, log, elapsed } = rig({
        hand,
        cover,
        onKey: () => {
          at.push(elapsed());
          state.on = at.length === nth;
        },
      });
      state.log = log;
      await human.type(text, { typos: false });
      expect([nth, state.lifted]).toEqual([nth, 1]);
      const lifted = log.indexOf('lifted');
      expect(held(log.slice(0, lifted))).toEqual([]);
      const last = log.slice(0, lifted).findLastIndex((line) => line.startsWith('key '));
      const down = held(log.slice(0, last + 1)).filter((key) => key !== 'Shift');
      overlaps += down.length > 1 ? 1 : 0;
      const keys = log.filter((line) => line.startsWith('key ')).map((line) => line.slice(4));
      const typed = keys
        .filter((key) => key !== 'Shift')
        .map((key) => (key === 'space' ? ' ' : key));
      expect(typed.join('')).toBe(text);
      // Every key that went down came up, once.
      expect(log.filter((line) => line.startsWith('keyup '))).toHaveLength(keys.length);
      // What the wait took is not made up for: the keys keep their gaps.
      const { human: free, elapsed: clock } = rig({ hand });
      await free.type(text, { typos: false });
      expect(elapsed() - clock()).toBeGreaterThanOrEqual(HUMAN_BOUNDS.handTravelMs[0] - 1);
    }
    expect(overlaps).toBeGreaterThan(0);
  });

  it('presses nothing that something came in front of as the keyboard got ready, and the whole of it after (F282)', async () => {
    const text = 'Say HELLO there';
    const typedIn = (log: readonly string[]) => {
      const down = new Set<string>();
      let typed = '';
      for (const line of log) {
        const [what, key = ''] = line.split(' ');
        if (what === 'keyup') down.delete(key);
        if (what !== 'key') continue;
        down.add(key);
        if (key === 'Shift') continue;
        // Shift is down for a capital, and for nothing else.
        expect([key, down.has('Shift')]).toEqual([key, /[A-Z]/.test(key)]);
        typed += key === 'space' || key === '' ? ' ' : key;
      }
      expect([...down]).toEqual([]);
      return typed;
    };
    const { human: free, log: all } = rig();
    await free.type(text, { typos: false });
    const presses = all.filter((line) => line.startsWith('key ')).length;
    for (let nth = 1; nth <= presses; nth += 1) {
      const { state, cover } = covering();
      let keys = 0;
      const { human, log } = rig({
        cover,
        beforeKey: () => {
          keys += 1;
          state.on ||= keys === nth;
        },
      });
      state.log = log;
      await human.type(text, { typos: false });
      expect([nth, typedIn(log)]).toEqual([nth, text]);
      expect(log.filter((line) => line.startsWith('covered '))).toHaveLength(1);
      expect(state.lifted).toBe(1);
    }
    // A shortcut and a lone key are pressed again as a whole.
    for (const nth of [1, 2]) {
      const { state, cover } = covering();
      let keys = 0;
      const { human, log } = rig({
        cover,
        beforeKey: () => {
          keys += 1;
          state.on ||= keys === nth;
        },
      });
      state.log = log;
      await human.chord(['Shift'], 'Tab');
      const after = log.slice(log.indexOf('lifted') + 1);
      expect(after).toEqual(['key Shift', 'key Tab', 'keyup Tab', 'keyup Shift']);
      const before = log.slice(0, log.indexOf('lifted'));
      expect(before.filter((line) => line.startsWith('key ')).length).toBe(nth - 1);
      expect(before.filter((line) => line.startsWith('keyup ')).length).toBe(nth - 1);
    }
  });

  it('moves and presses after it as it would have without it, for the same seed', async () => {
    const boxes = {
      '#go': { x: 300, y: 300, width: 80, height: 40 },
      '#q': { x: 200, y: 500, width: 300, height: 40 },
      '#far': { x: 1000, y: 650, width: 120, height: 40 },
    };
    const run = async (away: boolean) => {
      const { state, cover } = covering();
      let keys = 0;
      const { human, log } = rig({
        boxes,
        cover,
        onKey: () => {
          keys += 1;
          // A tab the second key opened.
          state.on ||= away && keys === 2;
        },
      });
      state.on = away;
      await human.click('#go');
      await human.click('#q');
      await human.type('hello there', { typos: false });
      // One that the text's last key opened, in front as the next key comes.
      state.on = away;
      await human.press('Tab');
      await human.click('#far');
      return {
        lifted: state.lifted,
        hand: log
          .filter((line) => /^(move|down|key) /.test(line))
          .map((line) => line.replace(/ @\d+$/, '')),
      };
    };
    const still = await run(false);
    const away = await run(true);
    expect([still.lifted, away.lifted]).toEqual([0, 3]);
    expect(away.hand).toEqual(still.hand);
  });

  it('looks again at what it is to press where it waited for its page, and only then (F313)', async () => {
    const boxes = { '#go': { x: 300, y: 300, width: 80, height: 40 } };
    for (const [message, still, pressed, looks] of [
      [false, false, true, 0],
      [true, false, false, 1],
      [true, true, true, 1],
    ] as const) {
      const { cover } = covering();
      const { human, log } = rig({ boxes, cover });
      let there: boolean = message;
      cover.cleared = () => {
        const was = there;
        there = false;
        return Promise.resolve(was);
      };
      await human.hover('#go');
      let looked = 0;
      const press = human.pressButton(() => {
        looked += 1;
        return Promise.resolve(still);
      });
      expect(await press).toBe(pressed);
      expect(looked).toBe(looks);
      expect(log.some((line) => line.startsWith('down'))).toBe(pressed);
    }
  });

  it('presses only once a message that came over the page on the way there is closed (F390)', async () => {
    const boxes = { '#go': { x: 300, y: 300, width: 80, height: 40 } };
    const { state, cover } = covering();
    const { human, log } = rig({ boxes, cover });
    state.log = log;
    let there = true;
    cover.cleared = () => {
      log.push(there ? 'closed' : 'nothing there');
      const was = there;
      there = false;
      return Promise.resolve(was);
    };
    await human.click('#go');
    const kinds = log.map((line) => line.split(' ')[0]);
    const closed = kinds.indexOf('closed');
    // Not on the way, but once the hand is there; looked at once more after.
    expect(kinds.slice(0, closed)).toContain('move');
    expect(kinds.slice(closed).filter((kind) => kind !== 'sleep')).toEqual([
      'closed',
      'nothing',
      'down',
      'up',
    ]);
  });

  it('draws its way back to the keys from the cover’s stream where the page is back while its keys go up', async () => {
    const boxes = { '#far': { x: 1000, y: 650, width: 120, height: 40 } };
    const text = 'Hello there, the other stairs are here';
    // The hand that lets its keys up the latest, so that one is held as a tab opens.
    const late = (each: string) => {
      const { hold, interval } = motorProfile(each).typing;
      return hold - interval;
    };
    const hand = SEEDS.reduce((best, each) => (late(each) > late(best) ? each : best));
    const run = async (opensAt: number) => {
      const { state, cover } = covering();
      let keys = 0;
      let backWhileUp = 0;
      // Whether the hand has seen the tab in front: the keys it holds go up then.
      let seenOn = false;
      const on = cover.on.bind(cover);
      cover.on = () => {
        seenOn ||= on();
        return on();
      };
      const rigged = rig({
        hand,
        boxes,
        cover,
        onKey: () => {
          keys += 1;
          state.on ||= keys === opensAt;
        },
        onKeyUp: () => {
          if (state.on && seenOn) {
            // The tab was answered at once: the persona is back as the key goes up.
            state.on = false;
            backWhileUp += 1;
            rigged.human.backOnPage(cover.random());
          }
        },
      });
      await rigged.human.type(text, { typos: false });
      await rigged.human.click('#far');
      return {
        backWhileUp,
        hand: rigged.log
          .filter((line) => /^(move|down) /.test(line))
          .map((line) => line.replace(/ @\d+$/, '')),
      };
    };
    const still = await run(0);
    let seen = 0;
    for (let nth = 1; nth <= text.length; nth += 1) {
      const away = await run(nth);
      seen += away.backWhileUp;
      expect([nth, away.hand]).toEqual([nth, still.hand]);
    }
    expect(seen).toBeGreaterThan(0);
  });

  it('presses no button, key or wheel before it, and not in the moment the page is back', async () => {
    for (const act of ['click', 'press', 'scroll'] as const) {
      const { state, cover } = covering();
      let keyAt = Number.NaN;
      const rigged = rig({
        cover,
        boxes: { '#go': { x: 300, y: 300, width: 80, height: 40 } },
        onKey: () => {
          keyAt = Number.isNaN(keyAt) ? rigged.elapsed() : keyAt;
        },
      });
      const { human, log, elapsed } = rigged;
      state.log = log;
      let back = 0;
      const lifted = cover.lifted.bind(cover);
      cover.lifted = () => {
        back = elapsed();
        return lifted();
      };
      state.on = true;
      await (act === 'click'
        ? human.click('#go')
        : act === 'press'
          ? human.press('Enter')
          : human.scrollTo(0.2));
      const first = log.findIndex((line) => /^(down|key|wheel) /.test(line));
      expect([act, state.lifted, log.indexOf('lifted') < first]).toEqual([act, 1, true]);
      if (act === 'click') {
        // Nor does the pointer travel over a page that is not in front.
        expect(log.findIndex((line) => line.startsWith('move '))).toBeGreaterThan(
          log.indexOf('lifted'),
        );
        const pressedAt = Number(/@(\d+)/.exec(log[first] ?? '')?.[1]) - 1000;
        expect(pressedAt - back).toBeGreaterThan(40);
      }
      if (act === 'press') {
        // The hand goes from the mouse to the keyboard first.
        expect(keyAt - back).toBeGreaterThanOrEqual(HUMAN_BOUNDS.handTravelMs[0] - 1);
      }
    }
  });
});

describe('a page that is not given every key (F282)', () => {
  /** The US keyboard, with a dead key for `é` and AltGr for `€`. */
  const layout = (key: string): KeyLevels =>
    key === 'é' || key === 'É'
      ? {
          ...usLayout('e'),
          keycode: null,
          compose: { dead: 'Dead:acute', base: key === 'é' ? 'e' : 'E' },
        }
      : key.startsWith('Dead:')
        ? { ...usLayout("'"), keycode: 48 }
        : key === '€'
          ? { ...usLayout('5'), altGr: true, shift: false }
          : usLayout(key);

  /**
   * A page in front of which a window comes as its `loses[0]`th key goes out:
   * that key and the others named reach nobody. The hand is told of the
   * window as the `tells`th goes out, the last of them unless said. With
   * `gone` the page is back before the hand looks.
   */
  const losing = (
    loses: readonly number[],
    said: (heard: HeardKeys) => HeardKeys = (heard) => heard,
    since: (at: number) => number | undefined = (at) => at,
    tells = loses.at(-1),
    gone = false,
  ) => {
    const heard: string[] = [];
    const state = { on: false, came: 0, lifted: 0, begun: 0, ended: 0 };
    let count = 0;
    let cameAt = 0;
    const token = (key: string) => (key.startsWith('Dead:') ? 'Dead' : key);
    const cover: Cover = {
      on: () => state.on,
      lifted: () => {
        state.on = false;
        state.lifted += 1;
        return Promise.resolve();
      },
      random: () => stream('empty-tab:rig'),
      came: () => state.came,
      cameAt: (nth) => (nth < state.came ? since(cameAt) : undefined),
    };
    const ear: KeyEar = {
      begin: () => {
        heard.length = 0;
        state.begun += 1;
        return Promise.resolve({
          heard: (keys) =>
            Promise.resolve(
              said(
                heard.length <= keys.length &&
                  heard.every((key, nth) => keys[nth] === null || keys[nth] === key)
                  ? { is: 'heard', count: heard.length, moved: false, changed: false }
                  : { is: 'unknown' },
              ),
            ),
          end: () => {
            state.ended += 1;
          },
        });
      },
    };
    const all: string[] = [];
    const rigged = rig({
      cover,
      ear,
      layout,
      onKey: (key) => {
        count += 1;
        if (cameAt === 0 && (count === loses[0] || count === tells)) {
          cameAt = rigged.elapsed() + 1000;
        }
        if (count === tells) {
          state.came += 1;
          state.on = !gone;
        }
        if (loses.includes(count)) {
          return;
        }
        const told = token(key);
        heard.push(told);
        all.push(told);
      },
    });
    /** What the page's field has: the letters, an accent and its letter as one. */
    const field = () => {
      let text = '';
      let accent = false;
      for (const key of all) {
        if (key === 'Shift' || key === 'AltGraph') continue;
        if (key !== 'Dead') {
          text += key === 'Enter' ? '\n' : !accent ? key : key === 'e' ? 'é' : 'É';
        }
        accent = key === 'Dead';
      }
      return text;
    };
    return {
      ...rigged,
      state,
      field,
      cover,
      ear,
    };
  };
  const text = 'Hello HELLO5€,\né okay É o';
  /** The keys of {@link text}, and whether an accent waits for its letter after each. */
  const keysOf = async () => {
    const { human, log } = rig({ layout });
    await human.type(text, { typos: false });
    const keys = log.filter((line) => line.startsWith('key ')).map((line) => line.slice(4));
    const dead = (key: string | undefined) => key?.startsWith('Dead:') === true;
    return {
      keys,
      dead,
      waits: (nth: number) => dead(keys[nth]) || (keys[nth] === 'Shift' && dead(keys[nth - 1])),
    };
  };

  it('waits for no page that does not answer longer than the browser takes to tell of a window (F357)', async () => {
    for (const comes of [false, true]) {
      const { human, ear, state } = losing([]);
      let asked = 0;
      Object.assign(ear, {
        toldWithinMs: 250,
        begin: () =>
          Promise.resolve({
            heard: () => {
              asked += 1;
              state.came += comes ? 1 : 0;
              return new Promise(() => undefined);
            },
            end: () => undefined,
          }),
      });
      const typed = human.type('ab', { typos: false }).then(
        () => 'typed',
        () => 'failed',
      );
      const waits = new Promise((resolve) => setTimeout(resolve, 100, 'waits'));
      // Where something came, the page is asked whatever that takes.
      expect(await Promise.race([typed, waits])).toBe(comes ? 'waits' : 'typed');
      expect(asked).toBeGreaterThan(0);
    }
  });

  it('fails where a tab nobody tells of may have had the keys the page did not hear (F531)', async () => {
    for (const [loses, may, fails] of [
      [[3, 4], true, true],
      [[3, 4], false, false],
      [[], true, false],
    ] as const) {
      const { human, ear, cover } = losing([...loses], undefined, undefined, 1e9);
      Object.assign(ear, { toldWithinMs: 250 });
      Object.assign(cover, { mayBe: () => may });
      const typed = human.type('abcd', { typos: false }).then(
        () => null,
        (thrown: unknown) => String(thrown),
      );
      const said = await typed;
      expect([loses.length, may, said !== null]).toEqual([loses.length, may, fails]);
      if (fails) {
        expect(said).toContain('a tab the page opened may have had the keys');
        expect(said).not.toContain('abcd');
      }
    }
  });

  it('types on from the first key it was not given, whichever that is', async () => {
    const { keys, dead, waits } = await keysOf();
    expect(keys).toContain('AltGraph');
    let split = 0;
    for (const lost of [1, 2, 3]) {
      for (let nth = 1; nth + lost - 1 <= keys.length; nth += 1) {
        const loses = Array.from({ length: lost }, (_unused, index) => nth + index);
        const { human, field, state, log: sent } = losing(loses);
        const typed = human.type(text, { typos: false });
        if (waits(nth - 2) || keys.slice(nth - 1, nth + lost - 1).some(dead)) {
          // The page has the accent without its letter, or the browser may hold it still.
          split += 1;
          await expect(typed).rejects.toMatchObject({ reason: 'unheard' });
          continue;
        }
        await typed;
        expect([nth, lost, field()]).toEqual([nth, lost, text]);
        expect([state.lifted, state.ended]).toEqual([1, 1]);
        const down = new Set<string>();
        for (const line of sent) {
          const [what, key = ''] = line.split(' ');
          if (what === 'key') down.add(key);
          if (what === 'keyup') down.delete(key);
        }
        expect([...down]).toEqual([]);
      }
    }
    // `é` is two keys, `É` three.
    expect(split).toBe(2 + 3 + (3 + 4) + (4 + 5));
  });

  it('types on where the page is back before the hand looked, and where nothing was lost', async () => {
    const { keys, waits, dead } = await keysOf();
    for (let nth = 1; nth <= keys.length; nth += 1) {
      const back = losing([nth], undefined, undefined, undefined, true);
      const typed = back.human.type(text, { typos: false });
      if (waits(nth - 2) || dead(keys[nth - 1])) {
        await expect(typed).rejects.toMatchObject({ reason: 'unheard' });
      } else {
        await typed;
        expect([nth, back.field(), back.state.lifted]).toEqual([nth, text, 0]);
      }
      const { human, field } = losing([], undefined, undefined, nth);
      const all = human.type(text, { typos: false });
      if (waits(nth - 1)) {
        // The accent waited behind the window.
        await expect(all).rejects.toMatchObject({ reason: 'unheard' });
      } else {
        await all;
        expect([nth, field()]).toEqual([nth, text]);
      }
    }
  });

  it('fails, and says no letter of the text, where nobody can tell or a wrong text would come of it', async () => {
    const secret = 'zqxjkv';
    for (const [loses, said, since, why] of [
      [[2], undefined, undefined, 'nobody can tell'],
      [[3, 4], (): HeardKeys => ({ is: 'unknown' }), undefined, 'nobody can tell'],
      [
        [3, 4],
        (heard: HeardKeys): HeardKeys => (heard.is === 'heard' ? { ...heard, moved: true } : heard),
        undefined,
        'focus elsewhere',
      ],
      // Its key came, and what the key gives may not have.
      [
        [],
        (heard: HeardKeys): HeardKeys => (heard.is === 'heard' ? { ...heard, doubt: true } : heard),
        undefined,
        'letter may not have gone in',
      ],
      // Sent long before the window began to come.
      [[3, 4], undefined, (at: number) => at + 2000, 'must have reached it'],
      // Nothing is missing, and the next letter would go wrong.
      [
        [],
        (heard: HeardKeys): HeardKeys => (heard.is === 'heard' ? { ...heard, moved: true } : heard),
        undefined,
        'focus elsewhere',
      ],
      [
        [],
        (heard: HeardKeys): HeardKeys =>
          heard.is === 'heard' ? { ...heard, changed: true } : heard,
        undefined,
        'changed or selected what was typed',
      ],
      [[], (): HeardKeys => ({ is: 'gone' }), undefined, 'another one now'],
      [[], (): HeardKeys => ({ is: 'list' }), undefined, 'nobody can tell'],
      // The page went as the last one went out, and took it for no Enter's doing.
      [[5, 6], (): HeardKeys => ({ is: 'gone' }), undefined, 'another one now'],
      // The last one, long after a window that took none.
      [[6], undefined, undefined, 'must have reached it'],
    ] as const) {
      // One in the middle: the window is told of only with the next key.
      const tells = loses.length < 2 ? 3 : undefined;
      const { human, log } = losing(loses, said, since, tells);
      const failed = await human.type(secret, { typos: false }).then(
        () => null,
        (thrown: unknown) => thrown as BehaviorError,
      );
      expect(failed?.reason).toBe('unheard');
      expect(failed?.message).toContain(why);
      expect(failed?.message).not.toMatch(/[zqxjkv]{2}|['"]/);
      expect(log.filter((line) => line.startsWith('key ')).length).toBeLessThanOrEqual(6);
    }
  });

  it('ends as it did where the page was given all, an Enter ended its document, or nothing came in front', async () => {
    const word = 'hello there';
    const run = async (
      loses: readonly number[],
      said?: (heard: HeardKeys) => HeardKeys,
      typed = word,
    ) => {
      const { human, log } = losing(loses, said);
      await human.type(typed, { typos: false });
      return log.filter((line) => line.startsWith('key ')).length;
    };
    expect(await run([])).toBe(word.length);
    expect(await run([], () => ({ is: 'gone' }))).toBe(word.length);
    expect(await run([6], () => ({ is: 'gone' }), 'hello\n')).toBe(6);
    // A page that hears nothing of its keys, with no window.
    expect(await run([], () => ({ is: 'unknown' }))).toBe(word.length);
    expect(await run([], () => ({ is: 'heard', count: 0, moved: false, changed: false }))).toBe(
      word.length,
    );
  });

  it('fails where another window that was there has the keys, and begins to hear anew with a text not begun', async () => {
    const nothing = (): HeardKeys => ({ is: 'heard', count: 0, moved: false, changed: false });
    for (const elsewhere of [true, false]) {
      const { human, cover } = losing([], nothing);
      cover.elsewhere = () => Promise.resolve(elsewhere);
      const typed = human.type('hello', { typos: false });
      await (elsewhere
        ? expect(typed).rejects.toMatchObject({ reason: 'unheard' })
        : expect(typed).resolves.toBeUndefined());
    }
    // A page that an Enter led to has no focus for a moment, or the one before is gone by then.
    for (const [away, last] of [
      [2, 'unknown'],
      [99, 'gone'],
    ] as const) {
      let asked = 0;
      const { human, cover } = losing([], () => ({ is: asked > 1 ? last : 'unknown' }));
      cover.elsewhere = () => Promise.resolve((asked += 1) <= away);
      await human.type('hello\n', { typos: false });
      expect(asked).toBe(2 + (last === 'gone' ? 0 : 1));
    }
    // The window took keys and gave the focus back while it was looked for.
    let looks = 0;
    const back = losing([], nothing);
    back.cover.elsewhere = () => Promise.resolve((looks += 1) < 3);
    await expect(back.human.type('hello', { typos: false })).rejects.toMatchObject({
      reason: 'unheard',
    });
    // A window before the first key: the page put its focus elsewhere, or has none behind a dialog.
    for (const [answers, fails] of [
      [['heard', 'heard'], true],
      [['heard', 'unknown'], false],
      [['unknown', 'heard'], false],
    ] as const) {
      let asked = 0;
      const { human, state, log } = losing([], (heard) => {
        const is = answers[asked];
        asked += 1;
        return is === undefined
          ? heard
          : is === 'heard'
            ? { is, count: 0, moved: asked === 1, changed: false }
            : { is };
      });
      state.on = true;
      const typed = human.type('hello', { typos: false });
      await (fails
        ? expect(typed).rejects.toMatchObject({ reason: 'unheard' })
        : expect(typed).resolves.toBeUndefined());
      expect(log.filter((line) => line.startsWith('key '))).toHaveLength(fails ? 0 : 5);
      expect([state.begun, state.ended]).toEqual([2, 2]);
    }
  });

  it('says which keys went out well before anything came in front', async () => {
    const asked: [number, number | undefined][] = [];
    const runs = async (tells: number | undefined) => {
      asked.length = 0;
      const { human, ear } = losing([], undefined, undefined, tells);
      const begin = ear.begin.bind(ear);
      ear.begin = async () => {
        const hearing = await begin();
        return {
          ...hearing,
          heard: (keys, sure) => {
            asked.push([keys.length, sure]);
            return hearing.heard(keys);
          },
        };
      };
      await human.type('abcdefghij', { typos: false });
      return asked;
    };
    // Nothing came: all but the last ones, by the hand's clock.
    const [calm] = await runs(undefined);
    expect(calm?.[0]).toBe(10);
    expect(calm?.[1]).toBeGreaterThan(5);
    expect(calm?.[1]).toBeLessThan(10);
    // A window as the eighth went out: those of the quarter of a second before it are in question.
    const [first] = await runs(8);
    expect(first?.[0]).toBe(8);
    expect(first?.[1]).toBeGreaterThan(3);
    expect(first?.[1]).toBeLessThan(8);
  });

  it('asks for the letter after an accent, and for no other key in its place', async () => {
    const asked: (string | null)[][] = [];
    const ear: KeyEar = {
      begin: () =>
        Promise.resolve({
          heard: (keys) => {
            asked.push([...keys]);
            return Promise.resolve({
              is: 'heard',
              count: keys.length,
              moved: false,
              changed: false,
            });
          },
          end: () => undefined,
        }),
    };
    await rig({ ear, layout, cover: losing([]).cover }).human.type('éÉ', { typos: false });
    expect(asked.at(-1)).toEqual(['Dead', 'e', 'Dead', 'Shift', 'E']);
  });

  it('presses a lone key and a shortcut again as a whole where the page was not given the key', async () => {
    for (const [modifiers, loses] of [
      [[], [1]],
      [['Shift'], [2]],
      [['Shift'], [1, 2]],
    ] as const) {
      const { human, field, state, log } = losing(loses);
      await human.chord(modifiers, 'Enter');
      expect([field(), state.lifted]).toEqual(['\n', 1]);
      expect(log.filter((line) => line === 'key Enter')).toHaveLength(2);
    }
    const { human, field, state } = losing([]);
    await human.press('Enter');
    expect([field(), state.ended]).toEqual(['\n', 1]);
    // Not a third time, and an arrow in an open list that no page hears of is not taken for given.
    await expect(
      losing([1, 2], undefined, undefined, 1).human.press('Enter'),
    ).rejects.toMatchObject({ reason: 'unheard' });
    const list = () => losing([1], () => ({ is: 'list' }));
    await expect(list().human.press('ArrowDown')).rejects.toMatchObject({ reason: 'unheard' });
    await list().human.press('Enter');
  });
});

describe('a Tab that leaves the page', () => {
  /**
   * A page with so many fields after the one that has the focus: one `Tab`
   * more is the browser's, and one the other way the page's again.
   */
  const page = (fields: number, opens = false, tabReturns = true) => {
    const state = { at: 0, came: 0, asked: 0 };
    const given: string[] = [];
    const held = new Set<string>();
    const away = () => state.at > fields;
    const cover: Cover = {
      on: () => false,
      lifted: () => Promise.resolve(),
      random: () => stream('empty-tab:rig'),
      came: () => state.came,
      tabReturns,
      elsewhere: () => {
        state.asked += 1;
        // Held, it would be repeated.
        expect(held.has('Tab')).toBe(false);
        return Promise.resolve(away());
      },
    };
    const rigged = rig({
      cover,
      ear: {
        begin: () =>
          Promise.resolve({ heard: () => Promise.resolve({ is: 'list' }), end: () => undefined }),
      },
      onKey: (key) => {
        if (!away()) {
          given.push(key);
        }
        if (key === 'Tab') {
          state.at += held.has('Shift') ? -1 : 1;
          state.came += opens ? 1 : 0;
        }
        held.add(key);
      },
      onKeyUp: (key) => held.delete(key),
    });
    const pressed = () =>
      rigged.log.filter((line) => line.startsWith('key ')).map((line) => line.slice(4));
    return { ...rigged, state, given, held, away, pressed };
  };

  it('ends a text there: nothing more is typed, and the hand goes back', async () => {
    for (const [text, fields, typed] of [
      ['a\tfix\n', 0, ['a', 'Tab']],
      ['a\t\t\tfix\n', 1, ['a', 'Tab', 'Tab']],
      ['a\t', 0, ['a', 'Tab']],
      ['a\tFix\n', 0, ['a', 'Tab']],
    ] as const) {
      const { human, pressed, given, held, away, log } = page(fields);
      await expect(human.type(text, { typos: false }), text).rejects.toMatchObject({
        reason: 'tab_left',
        message: TAB_LEFT,
      });
      expect(pressed(), text).toEqual([...typed, 'Shift', 'Tab']);
      // The page was given what was typed up to there, and is asked for the keys again.
      expect(given, text).toEqual([...typed]);
      expect([away(), held.size], text).toEqual([false, 0]);
      // The way back comes after the keys lent for the text are given back.
      expect(log.findIndex((line) => line.startsWith('unprepare'))).toBeLessThan(
        log.lastIndexOf('key Shift'),
      );
    }
  });

  it('types on where the page still has the keys', async () => {
    const { human, pressed, given, state } = page(2);
    await human.type('a\tB\tc', { typos: false });
    expect(pressed()).toEqual(['a', 'Tab', 'Shift', 'B', 'Tab', 'c']);
    expect(given).toEqual(pressed());
    expect(state.asked).toBe(4);
    // A text without one asks nothing.
    const plain = page(2);
    await plain.human.type('a b\n', { typos: false });
    expect(plain.state.asked).toBe(0);
  });

  it('fails a lone one too, and goes back the other way it came', async () => {
    const { human, pressed, away } = page(0);
    await expect(human.press('Tab')).rejects.toMatchObject({ reason: 'tab_left' });
    expect([pressed(), away()]).toEqual([['Tab', 'Shift', 'Tab'], false]);
    const within = page(1);
    await within.human.press('Tab');
    expect(within.pressed()).toEqual(['Tab']);
    const before = page(-1);
    before.state.at = -1;
    await before.human.backByTab(true);
    expect(before.pressed()).toEqual(['Tab']);
  });

  it('goes back once: a page that has not the keys then either is given no more', async () => {
    for (const act of ['press', 'type'] as const) {
      const { human, pressed, state, held, away } = page(0);
      // Two `Tab`s from the page, not one.
      state.at = 1;
      const acted = act === 'press' ? human.press('Tab') : human.type('\tb', { typos: false });
      await expect(acted, act).rejects.toMatchObject({ reason: 'tab_left', message: TAB_LEFT });
      expect(pressed(), act).toEqual(['Tab', 'Shift', 'Tab']);
      expect([away(), held.size], act).toEqual([true, 0]);
    }
  });

  it('does not go back where the browser does not give the page its keys for it', async () => {
    for (const act of ['press', 'type'] as const) {
      const { human, pressed, held } = page(0, false, false);
      const acted = act === 'press' ? human.press('Tab') : human.type('\tb', { typos: false });
      await expect(acted, act).rejects.toMatchObject({ reason: 'tab_left', message: TAB_LEFT });
      expect([pressed(), held.size], act).toEqual([['Tab'], 0]);
    }
  });

  it('takes no page for left that something came in front of', async () => {
    const { human, pressed } = page(0, true);
    await human.press('Tab').catch(() => undefined);
    expect(pressed()).not.toContain('Shift');
  });

  it('asks until the page says the same often enough, and not for ever', async () => {
    const looks = async (says: string, came = Number.POSITIVE_INFINITY) => {
      let asked = 0;
      const left = await leftByTab(
        () => Promise.resolve(says[asked++ % says.length] === '-'),
        () => asked >= came,
        () => Promise.resolve(),
      );
      return [left, asked];
    };
    // `+`: the page has the keys.
    expect(await looks('+')).toEqual([false, 2]);
    expect(await looks('-')).toEqual([true, 4]);
    // The browser took them only after the first answer.
    expect(await looks('+-----')).toEqual([true, 5]);
    // A page on its way to another document has them again soon.
    expect(await looks('---++')).toEqual([false, 5]);
    expect(await looks('+-')).toEqual([false, 12]);
    expect(await looks('-', 4)).toEqual([false, 4]);
    expect(['Tab', 'Shift+Tab', 'a', 'Tab+a', '+'].filter(movesFocus)).toEqual([
      'Tab',
      'Shift+Tab',
    ]);
  });
});

describe('a hand whose page goes on to another document (F339)', () => {
  const kinds = (log: readonly string[]) => log.map((line) => line.split(' ')[0]);

  it('moves the mouse over that one before the wheel turns, as on the first', async () => {
    const { human, log } = rig();
    await human.scrollTo(0.2);
    expect(kinds(log)[0]).toBe('move');
    log.length = 0;
    // The same document: the mouse is over it.
    await human.scrollTo(0.4);
    expect(kinds(log)).not.toContain('move');
    log.length = 0;
    human.onNewPage();
    await human.scrollTo(0.6);
    expect(kinds(log)[0]).toBe('move');
    expect(kinds(log)).toContain('wheel');
  });

  it('does so where the document comes between two turns of the wheel too, and not after what stays on the page', async () => {
    for (const another of [true, false]) {
      const { human, log } = rig();
      let asked = 0;
      let at = Number.NaN;
      await human.scrollTo(0.8, Number.POSITIVE_INFINITY, () => {
        asked += 1;
        if (asked !== 2) {
          return Promise.resolve(false);
        }
        if (another) {
          human.onNewPage();
        }
        at = log.length;
        return Promise.resolve(true);
      });
      expect([another, kinds(log)[at]]).toEqual([another, another ? 'move' : 'wheel']);
      expect(kinds(log.slice(at))).toContain('wheel');
    }
  });
});

describe('a persona at its mouse and keyboard', () => {
  it('travels to an element, rests, and clicks inside it', async () => {
    const box = { x: 700, y: 300, width: 140, height: 40 };
    const { human, log, pointer, elapsed } = rig({ boxes: { '#go': box } });
    await human.click('#go');
    // Screen coordinates: the viewport begins 90 pixels below the top of the screen.
    expect(pointer().x).toBeGreaterThan(box.x);
    expect(pointer().x).toBeLessThan(box.x + box.width);
    expect(pointer().y).toBeGreaterThan(box.y + 90);
    expect(pointer().y).toBeLessThan(box.y + box.height + 90);
    const moves = log.filter((entry) => entry.startsWith('move')).length;
    expect(moves).toBeGreaterThan(8);
    expect(log.slice(-2).map((entry) => entry.split(' @')[0])).toEqual(['down left', 'up left']);
    const stamp = (entry: string | undefined) => Number(entry?.split('@')[1]);
    // A rest before the click, a button held for a moment.
    expect(stamp(log.at(-2)) - stamp(log.at(-3))).toBeGreaterThan(60);
    expect(stamp(log.at(-1)) - stamp(log.at(-2))).toBeGreaterThan(34);
    expect(human.counts).toMatchObject({ moves: 1, clicks: 1, positions: moves });
    expect(elapsed()).toBeGreaterThan(300);
  });

  it('hands the mouse each position at its own time, never several at once (F284)', async () => {
    const boxes = {
      '#far': { x: 60, y: 40, width: 120, height: 40 },
      '#near': { x: 900, y: 600, width: 120, height: 40 },
    };
    for (const hand of SEEDS.slice(0, 8)) {
      const { human, log } = rig({ boxes, hand });
      await human.hover('#far');
      await human.hover('#near');
      const times = log
        .filter((entry) => entry.startsWith('move'))
        .map((entry) => Number(entry.split('@')[1]));
      expect(human.counts).toMatchObject({ moves: 2, positions: times.length });
      expect(times.length).toBeGreaterThan(20);
      // A mouse reports every 4 or 8 ms, a little early or late.
      const gaps = times.slice(1).map((time, index) => time - (times[index] ?? time));
      expect(Math.min(...gaps)).toBeGreaterThan(0);
    }
  });

  it('scrolls an element into view with the wheel before going to it', async () => {
    const { human, log, scrollY } = rig({
      boxes: { '#deep': { x: 100, y: 2600, width: 200, height: 40 } },
    });
    await human.hover('#deep');
    expect(log.filter((entry) => entry === 'wheel down').length).toBeGreaterThan(10);
    expect(2600 - scrollY()).toBeGreaterThan(0);
    expect(2600 - scrollY()).toBeLessThan(800);
    expect(human.counts.notches).toBe(log.filter((entry) => entry.startsWith('wheel')).length);
  });

  it('goes to an element where the page comes to rest, not where it glides past (F66)', async () => {
    // A slow machine: the page takes a second and a half to get where a
    // flick sent it, far longer than the hand's own pause after the wheel.
    const on = (pointer: Point, box: Box, scrollY: number) =>
      pointer.x > box.x &&
      pointer.x < box.x + box.width &&
      pointer.y - 90 > box.y - scrollY &&
      pointer.y - 90 < box.y - scrollY + box.height;
    const deep = { x: 100, y: 2600, width: 200, height: 40 };
    const down = rig({ boxes: { '#deep': deep }, glideMs: 1500 });
    await down.human.hover('#deep');
    expect(on(down.pointer(), deep, down.scrollY())).toBe(true);

    // A reader who scrolled down and goes back up to a link near the top,
    // the page still gliding from the reading when the hand sets out.
    const near = { x: 300, y: 420, width: 160, height: 22 };
    const back = rig({ boxes: { '#next': near }, glideMs: 1500, scrollHeight: 6000 });
    expect(await back.human.scrollTo(0.5)).toBe('depth');
    await back.human.hover('#next');
    expect(on(back.pointer(), near, back.scrollY())).toBe(true);
  });

  it('turns the wheel up for a link whose top shows at the top of the window (F164)', async () => {
    // The crawl's reading room as a persona with a tall window read it: the
    // page at its end, and the link to click with its middle 5 pixels from
    // the top. Until F164 the hand flicked down, which a page at its end
    // does not follow, and gave up after three flicks.
    const edge = { x: 300, y: 396, width: 160, height: 18 };
    const page = rig({ boxes: { '#next': edge }, scrollHeight: 1200 });
    expect(await page.human.scrollTo(1)).toBe('depth');
    expect(page.scrollY()).toBe(400);
    expect(edge.y + edge.height / 2 - page.scrollY()).toBe(5);
    const read = page.log.length;
    await page.human.click('#next');
    const middle = edge.y + edge.height / 2 - page.scrollY();
    expect(middle).toBeGreaterThanOrEqual(12);
    expect(middle).toBeLessThanOrEqual(800 - 12);
    const wheel = page.log.slice(read).filter((entry) => entry.startsWith('wheel'));
    expect(wheel.length).toBeGreaterThan(0);
    expect(wheel.every((entry) => entry === 'wheel up')).toBe(true);
    const pointer = page.pointer();
    expect(pointer.y - 90).toBeGreaterThan(edge.y - page.scrollY());
    expect(pointer.y - 90).toBeLessThan(edge.y + edge.height - page.scrollY());
  });

  it('goes to the part of an element that shows when the page scrolls no further (F164)', async () => {
    // At the top of a page, a link whose middle is 6 pixels from the top of
    // the window: no flick up moves the page, and half of it shows.
    const top = { x: 300, y: -3, width: 160, height: 18 };
    const high = rig({ boxes: { '#top': top }, scrollHeight: 4000 });
    await high.human.click('#top');
    expect(high.scrollY()).toBe(0);
    expect(high.pointer().y - 90).toBeGreaterThanOrEqual(0);
    expect(high.pointer().y - 90).toBeLessThan(top.y + top.height);
    expect(
      high.log.filter((entry) => entry.startsWith('wheel')).every((entry) => entry === 'wheel up'),
    ).toBe(true);
    expect(high.log.at(-1)?.startsWith('up left')).toBe(true);
    // At the end of a page, one whose middle is 5 pixels from the bottom.
    const bottom = { x: 300, y: 1186, width: 160, height: 18 };
    const low = rig({ boxes: { '#bottom': bottom }, scrollHeight: 1200 });
    expect(await low.human.scrollTo(1)).toBe('depth');
    expect(low.scrollY()).toBe(400);
    expect(bottom.y + bottom.height / 2 - low.scrollY()).toBe(795);
    await low.human.click('#bottom');
    expect(low.scrollY()).toBe(400);
    expect(low.pointer().y - 90).toBeGreaterThan(bottom.y - low.scrollY());
    expect(low.pointer().y - 90).toBeLessThan(800);
    expect(low.log.at(-1)?.startsWith('up left')).toBe(true);
  });

  it('says so when there is no such element, or it cannot be reached', async () => {
    const { human } = rig({
      boxes: { '#below': { x: 0, y: 9000, width: 10, height: 10 } },
      scrollHeight: 1200,
    });
    await expect(human.click('#missing')).rejects.toMatchObject({ reason: 'element_not_found' });
    const stuck: unknown = await human.hover('#below').catch((error: unknown) => error);
    expect(stuck).toBeInstanceOf(BehaviorError);
    expect(stuck).toMatchObject({ reason: 'element_not_reachable' });
    // What it saw when it gave up, for the log: the page at its end, the
    // last flicks moving nothing.
    const seen = (stuck as BehaviorError).seen;
    expect(seen.length).toBeGreaterThanOrEqual(2);
    expect(seen.at(-1)).toMatchObject({ direction: 'down', scrollHeight: 1200, viewport: 800 });
    expect(seen.at(-1)?.after).toBe(seen.at(-1)?.before);
    expect(seen.at(-1)?.middle).toBeGreaterThan(800);
  });

  it('scrolls to a depth in flicks with rests, moving the mouse first, sometimes back', async () => {
    const { human, log, scrollY, elapsed } = rig({ scrollHeight: 12_000 });
    await human.scrollTo(0.8);
    const target = (12_000 - 800) * 0.8;
    expect(scrollY()).toBeGreaterThanOrEqual(target - 40);
    expect(scrollY()).toBeLessThan(target + 114 * 6);
    // A hand touches the mouse before it turns the wheel.
    expect(log[0]).toMatch(/^move/);
    expect(log.indexOf('wheel down')).toBeGreaterThan(0);
    expect(log.filter((entry) => entry === 'wheel up').length).toBeGreaterThan(0);
    // Reading takes time: far more than the wheel alone.
    expect(elapsed()).toBeGreaterThan(20_000);
    expect(human.counts.notches).toBe(log.filter((entry) => entry.startsWith('wheel')).length);
  });

  it('stops scrolling at a deadline, at the end of the page, and on a page that does not scroll', async () => {
    const limited = rig({ scrollHeight: 30_000 });
    await limited.human.scrollTo(1, 1000 + 4000);
    expect(limited.scrollY()).toBeLessThan(6000);
    // It ends at the deadline, give or take the flick that was under way:
    // a rest of several seconds is not sat out after it.
    expect(limited.elapsed()).toBeGreaterThan(3000);
    expect(limited.elapsed()).toBeLessThan(4000 + 1500);
    // The same hand, given more time, scrolls further.
    const longer = rig({ scrollHeight: 30_000 });
    await longer.human.scrollTo(1, 1000 + 12_000);
    expect(longer.scrollY()).toBeGreaterThan(limited.scrollY());
    expect(longer.elapsed()).toBeLessThan(12_000 + 1500);
    const short = rig({ scrollHeight: 800 });
    await short.human.scrollTo(1);
    expect(short.human.counts.notches).toBe(0);
    const frozen = rig({ scrollHeight: 5000, notchPx: 0 });
    await frozen.human.scrollTo(0.5);
    // One flick, and one more once the page has drawn.
    expect(frozen.human.counts.notches).toBeLessThanOrEqual(12);
    expect(frozen.paints).toHaveLength(2);
  });

  it('turns the wheel once the page draws, and again when a flick moved nothing', async () => {
    // A new document draws nothing for its first 700 ms: the hand waits
    // for it before it touches the mouse.
    const late = rig({ scrollHeight: 12_000, dark: [0, 700] });
    expect(await late.human.scrollTo(0.8)).toBe('depth');
    expect(late.paints[0]).toBe(733);
    expect(late.scrollY()).toBeGreaterThanOrEqual((12_000 - 800) * 0.8 - 40);
    // A page that stops drawing after it was first seen loses the first
    // flick; the hand waits for it to draw and goes on to the depth.
    const stalled = rig({ scrollHeight: 12_000, dark: [100, 1500] });
    expect(await stalled.human.scrollTo(0.8)).toBe('depth');
    expect(stalled.paints.slice(0, 2)).toEqual([33, 1533]);
    expect(stalled.scrollY()).toBeGreaterThanOrEqual((12_000 - 800) * 0.8 - 40);
    // A page that never draws is waited for twice, at most two seconds
    // each time, and then it is a page that does not scroll.
    const dead = rig({ scrollHeight: 12_000, dark: [0, 3_600_000] });
    expect(await dead.human.scrollTo(0.8)).toBe('page');
    expect(dead.paints).toHaveLength(2);
    expect(dead.paints[0]).toBe(2000);
    expect((dead.paints[1] ?? 0) - 2000).toBeGreaterThanOrEqual(2000);
    expect(dead.scrollY()).toBe(0);
  });

  it('touches nothing until the browser gives the page its input, and is no slower where it does (F421)', async () => {
    // A click, a key of the layout, and one it types with a dead key.
    for (const what of ['click', 'Tab', 'é'] as const) {
      const act = async (heldUntil?: number) => {
        const keys: number[] = [];
        const rigged = rig({
          boxes: { '#go': { x: 300, y: 300, width: 80, height: 40 } },
          layout: (key) =>
            key === 'é'
              ? {
                  ...usLayout('e'),
                  keycode: null,
                  compose: { dead: 'Dead:acute', base: 'e' },
                }
              : usLayout(key),
          onKey: () => keys.push(rigged.elapsed()),
          ...(heldUntil === undefined ? {} : { heldUntil }),
        });
        await (what === 'click' ? rigged.human.click('#go') : rigged.human.press(what));
        const moved = rigged.log
          .map((line) => /^(?:move|down|up) .*@(\d+)$/.exec(line)?.[1])
          .filter((at) => at !== undefined)
          .map((at) => Number(at) - 1000);
        const log = rigged.log.map((line) => line.replace(/ @\d+/, ''));
        return { log, first: Math.min(...moved, ...keys), took: rigged.elapsed() };
      };
      const free = await act();
      expect(free.first).toBeLessThan(650);
      expect(await act(0)).toEqual(free);
      const held = await act(650);
      expect([what, held.first >= 650]).toEqual([what, true]);
      // The hand does the same as on any page, only later.
      expect(held.log).toEqual(free.log);
    }
  });

  it('says why the scrolling ended: the depth, the deadline, or the page', async () => {
    // The depth asked was reached.
    const read = rig({ scrollHeight: 12_000 });
    expect(await read.human.scrollTo(0.8)).toBe('depth');
    expect(read.scrollY()).toBeGreaterThanOrEqual((12_000 - 800) * 0.8 - 40);
    // Already there: no wheel is turned, and it is the depth all the same.
    const notches = read.human.counts.notches;
    expect(
      await read.human.scrollTo(0.5, Number.POSITIVE_INFINITY, undefined, { upToo: false }),
    ).toBe('depth');
    expect(read.human.counts.notches).toBe(notches);

    // The time ran out first, well short of the depth.
    const hurried = rig({ scrollHeight: 30_000 });
    expect(await hurried.human.scrollTo(0.9, 1000 + 5000)).toBe('deadline');
    expect(hurried.scrollY()).toBeGreaterThan(0);
    expect(hurried.scrollY()).toBeLessThan((30_000 - 800) * 0.5);
    expect(hurried.elapsed()).toBeLessThan(5000 + 1500);
    // A deadline that has passed before the first flick turns no wheel.
    const late = rig({ scrollHeight: 30_000 });
    expect(await late.human.scrollTo(0.9, 0)).toBe('deadline');
    expect(late.human.counts.notches).toBe(0);
    // A depth that the last flick before the deadline reached counts as
    // reached: the page was read as far as was asked.
    const justInTime = rig({ scrollHeight: 2400 });
    const needed = rig({ scrollHeight: 2400 });
    expect(await needed.human.scrollTo(0.5)).toBe('depth');
    // The same hand on the same page, with a deadline inside its last rest.
    expect(await justInTime.human.scrollTo(0.5, 1000 + needed.elapsed() - 100)).toBe('depth');
    expect(justInTime.scrollY()).toBe(needed.scrollY());
    expect(justInTime.elapsed()).toBeLessThan(needed.elapsed());

    // The page: one that just fills its window, one shorter than it, and
    // one that does not move for a wheel.
    const whole = rig({ scrollHeight: 800 });
    expect(await whole.human.scrollTo(0.9)).toBe('page');
    expect(whole.human.counts.notches).toBe(0);
    const shorter = rig({ scrollHeight: 640 });
    expect(await shorter.human.scrollTo(0.9)).toBe('page');
    const frozen = rig({ scrollHeight: 5000, notchPx: 0 });
    expect(await frozen.human.scrollTo(0.5)).toBe('page');
    expect(frozen.scrollY()).toBe(0);
    // The time given does not change what the page is.
    const frozenInTime = rig({ scrollHeight: 5000, notchPx: 0 });
    expect(await frozenInTime.human.scrollTo(0.5, 1000 + 60_000)).toBe('page');
  });

  it('splits a click into its two halves for a caller that looks in between', async () => {
    const box = { x: 700, y: 300, width: 140, height: 40 };
    const whole = rig({ boxes: { '#go': box } });
    await whole.human.click('#go');
    const halves = rig({ boxes: { '#go': box } });
    await halves.human.hover('#go');
    expect(halves.log.some((entry) => entry.startsWith('down'))).toBe(false);
    expect(halves.human.counts.clicks).toBe(0);
    await halves.human.pressButton();
    // The same hand and the same seeds: the two halves are the click, move for move.
    expect(halves.log).toEqual(whole.log);
    expect(halves.human.counts).toEqual(whole.human.counts);
  });

  it('types key by key at its pace, and presses a key with its modifiers', async () => {
    const { human, log, elapsed } = rig();
    await human.type('Hi you', { typos: false });
    expect(log).toEqual(
      expect.arrayContaining(['key Shift', 'key H', 'keyup Shift', 'key u', 'keyup u']),
    );
    expect(log.indexOf('key Shift')).toBeLessThan(log.indexOf('key H'));
    // The keyboard is ready before the first key and given back after the
    // last (browser-07): the plan's clock starts once it is ready.
    expect(log[0]).toMatch(/^prepare Hi you @/);
    expect(log.at(-1)).toMatch(/^unprepare @/);
    expect(log.at(-2)).toMatch(/^keyup /);
    expect(human.counts.keys).toBe(7);
    expect(elapsed()).toBeGreaterThan(5 * 60);
    const before = log.length;
    await human.press('A');
    expect(log.slice(before)).toEqual(['key Shift', 'key A', 'keyup A', 'keyup Shift']);
    await human.chord(['Alt'], 'ArrowLeft');
    expect(log.slice(-4)).toEqual(['key Alt', 'key ArrowLeft', 'keyup ArrowLeft', 'keyup Alt']);
    expect(human.counts.keys).toBe(7 + 2 + 2);
    // Of a Mac's Command the hand lets go first (F529).
    await human.chord(['Meta'], 'a');
    expect(log.slice(-4)).toEqual(['key Meta', 'key a', 'keyup Meta', 'keyup a']);
  });

  it('goes back with the keys of the persona\u2019s system, where its layout has them (F576)', async () => {
    const pressed = async (layout: typeof usLayout, shortcutKey: 'Control' | 'Meta') => {
      const { human, log } = rig({ layout });
      await human.goBack(shortcutKey);
      return log.filter((entry) => entry.startsWith('key '));
    };
    expect(await pressed(usLayout, 'Meta')).toEqual(['key Meta', 'key [']);
    expect(await pressed(germanLayout, 'Meta')).toEqual(['key Alt', 'key ArrowLeft']);
    expect(await pressed(usLayout, 'Control')).toEqual(['key Alt', 'key ArrowLeft']);
  });

  it('presses no key of a way back that may not be gone any more, once the page is there to hear it (F734)', async () => {
    let heard = false;
    const ear = {
      begin: () => {
        heard = true;
        return Promise.resolve(undefined);
      },
    } as unknown as KeyEar;
    const { human, log } = rig({ ear });
    const gone = () => {
      throw new Error(heard ? 'the page is gone' : 'asked too soon');
    };
    await expect(human.goBack('Control', gone)).rejects.toThrow('the page is gone');
    expect(log.filter((entry) => entry.startsWith('key'))).toEqual([]);
  });

  it('gives the lent keys back when typing fails, even when the lending itself failed', async () => {
    // A key the display refuses half way through the text (browser-07).
    const refused = rig({ refuse: 'y' });
    await expect(refused.human.type('Hi you', { typos: false })).rejects.toThrow(/refused y/);
    expect(refused.log[0]).toMatch(/^prepare Hi you @/);
    expect(refused.log.at(-1)).toMatch(/^unprepare @/);
    expect(refused.log).not.toContain('key o');
    // A lending refused before the first key: nothing typed, and nothing
    // given back by the typing, which holds nothing (the device gives back
    // what it lent before it throws).
    const unlent = rig({ refuse: 'prepare' });
    await expect(unlent.human.type('Hi', { typos: false })).rejects.toThrow(/refused the lending/);
    expect(unlent.log.filter((entry) => entry.startsWith('key '))).toEqual([]);
    expect(unlent.log.filter((entry) => entry.startsWith('unprepare'))).toEqual([]);
  });

  it("leaves a typist's gap between keys pressed one after another: a select's arrows (F244)", async () => {
    // A select chosen by the keyboard pressed its arrows each as the last
    // came up: no gap between a release and the next press.
    const keys: [string, string, number][] = [];
    let now = () => 0;
    const parts = rig({
      onKey: (key) => keys.push(['down', key, now()]),
      onKeyUp: (key) => keys.push(['up', key, now()]),
    });
    now = parts.elapsed;
    for (let step = 0; step < 20; step += 1) {
      await parts.human.press('ArrowDown');
    }
    await parts.human.press('Enter');
    const downs = keys.filter(([action]) => action === 'down');
    const ups = keys.filter(([action]) => action === 'up');
    expect(downs.map(([, key]) => key)).toEqual([
      ...Array.from({ length: 20 }, () => 'ArrowDown'),
      'Enter',
    ]);
    const gaps: number[] = [];
    for (let index = 1; index < downs.length; index += 1) {
      const [, key, at] = downs[index] ?? ['', '', 0];
      const [, lastKey, lastAt] = downs[index - 1] ?? ['', '', 0];
      const [, , upAt] = ups[index - 1] ?? ['', '', 0];
      // The same key tapped again at a finger's pace (the review of #115:
      // 20 arrows at 9.5 a second), another key a key interval after the
      // last press, and the same key a moment after it came up.
      const [min, max] = key === lastKey ? HUMAN_BOUNDS.keyRepeatMs : HUMAN_BOUNDS.keyIntervalMs;
      expect(at - lastAt).toBeGreaterThanOrEqual(min - 0.11);
      expect(at - lastAt).toBeLessThanOrEqual(max + 50);
      expect(at - upAt).toBeGreaterThanOrEqual(key === lastKey ? REPRESS_MS[0] - 0.11 : 0);
      gaps.push(at - lastAt);
    }
    // Not a metronome either, and at most seven a second.
    expect(new Set(gaps.map((gap) => Math.round(gap))).size).toBeGreaterThan(10);
    expect(20_000 / gaps.slice(0, 19).reduce((sum, gap) => sum + gap, 0)).toBeLessThan(7);
  });

  it('presses a chord again as the same keys again, its key with another modifier as the same key, and another key as another (the review of #115, F270)', async () => {
    // The chord's first modifier was compared with the last chord's key:
    // Shift+Tab again got a key interval, and no wait for Shift to come up.
    const keys: [string, string, number][] = [];
    let now = () => 0;
    const parts = rig({
      onKey: (key) => keys.push(['down', key, now()]),
      onKeyUp: (key) => keys.push(['up', key, now()]),
    });
    now = parts.elapsed;
    for (let step = 0; step < 20; step += 1) {
      await parts.human.chord(['Shift'], 'Tab');
    }
    await parts.human.chord(['Alt'], 'Tab');
    await parts.human.chord(['Control'], 'Home');
    const at = (action: string, key: string) =>
      keys.filter(([what, which]) => what === action && which === key).map(([, , when]) => when);
    const shiftDowns = at('down', 'Shift');
    const shiftUps = at('up', 'Shift');
    const tabDowns = at('down', 'Tab');
    for (let index = 1; index < 20; index += 1) {
      // A finger's repeat from the last chord's key, and a moment after
      // its last key (Shift) came up.
      expect((shiftDowns[index] ?? 0) - (tabDowns[index - 1] ?? 0)).toBeGreaterThanOrEqual(
        HUMAN_BOUNDS.keyRepeatMs[0] - 0.11,
      );
      expect((shiftDowns[index] ?? 0) - (shiftUps[index - 1] ?? 0)).toBeGreaterThanOrEqual(
        REPRESS_MS[0] - 0.11,
      );
    }
    // Tab with another modifier: the same key tapped again (F270: it was
    // another key, a key interval from the last).
    const altTab = (at('down', 'Alt')[0] ?? 0) - (tabDowns[19] ?? 0);
    expect(altTab).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyRepeatMs[0] - 0.11);
    // A chord on another key: a key interval from the last chord's key.
    const other = (at('down', 'Control')[0] ?? 0) - (tabDowns[20] ?? 0);
    expect(other).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[0] - 0.11);
  });

  it('draws a key interval, a key tapped again and the hand’s way to the keyboard inside their bounds, none piled on a bound (the review of #115, F270)', () => {
    // Clamped, a fast hand's draws sat on 140 ms (a third of them) and on
    // 250 ms (two in five): a select's arrows at one fixed pace.
    for (const [draw, [min, max], label] of [
      [drawKeyInterval, HUMAN_BOUNDS.keyIntervalMs, 'interval'],
      [drawKeyRepeat, HUMAN_BOUNDS.keyRepeatMs, 'repeat'],
      [drawHandTravel, HUMAN_BOUNDS.handTravelMs, 'travel'],
    ] as const) {
      for (let index = 0; index < 160; index += 1) {
        const hand = motorProfile(index.toString(16).padStart(64, '0'));
        const random = stream(label, index.toString(16).padStart(64, '0'));
        const values = Array.from({ length: 200 }, () => draw(hand, random));
        expect(Math.min(...values)).toBeGreaterThanOrEqual(min);
        expect(Math.max(...values)).toBeLessThanOrEqual(max);
        const onBound = values.filter((value) => value === min || value === max);
        expect(onBound).toEqual([]);
        expect(new Set(values.map((value) => Math.round(value / 10))).size).toBeGreaterThan(5);
      }
    }
    // The same profile and stream draw the same.
    const hand = motorProfile(seed);
    expect(drawKeyRepeat(hand, stream('again'))).toBe(drawKeyRepeat(hand, stream('again')));
    expect(drawHandTravel(hand, stream('again'))).toBe(drawHandTravel(hand, stream('again')));
  });

  it('presses Shift again in a text only a moment after it came up (F270)', () => {
    // `A`, `b`, `C`: Shift came up for `b` and went down for `C` 5 to 30
    // ms later, or as it came up; a finger lifts a key before it presses
    // it again, as for any key (F202).
    const text = 'AbCdEfGhIjKlMnOpQrSt UvWxYz'.repeat(3);
    for (let index = 0; index < 160; index += 1) {
      const each = index.toString(16).padStart(64, '0');
      const plan = planTyping(text, usLayout, motorProfile(each), stream('shift-again', each), {
        typos: false,
      });
      let up: number | null = null;
      for (const action of plan.actions.filter((entry) => entry.key === 'Shift')) {
        if (action.action === 'up') {
          up = action.t;
        } else if (up !== null) {
          expect(action.t - up).toBeGreaterThanOrEqual(REPRESS_MS[0] - 0.11);
        }
      }
      // And the text's intervals stay inside the spec.
      for (const interval of keyIntervals(plan.actions)) {
        expect(interval).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[0] - 0.11);
        expect(interval).toBeLessThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[1] + 0.11);
      }
    }
  });

  it('presses Shift again a moment after it came up even where its release came late (the review of F270)', async () => {
    // The plan keeps Shift up 15 ms and more; a release the machine sent
    // 12 ms late left less than that between it and the next press.
    for (const each of SEEDS.slice(0, 8)) {
      const shifts: [string, number][] = [];
      let now = () => 0;
      const parts = rig({
        hand: each,
        keyUpTakes: (key) => (key === 'Shift' ? 12 : 0),
        onKey: (key) => {
          if (key === 'Shift') {
            shifts.push(['down', now()]);
          }
        },
        onKeyUp: (key) => {
          if (key === 'Shift') {
            shifts.push(['up', now()]);
          }
        },
      });
      now = parts.elapsed;
      await parts.human.type('AbCdEfGhIjKlMnOpQrSt', { typos: false });
      let up: number | null = null;
      for (const [kind, at] of shifts) {
        if (kind === 'up') {
          up = at;
        } else if (up !== null) {
          expect(at - up).toBeGreaterThanOrEqual(REPRESS_MS[0] - 0.11);
        }
      }
      expect(shifts.length).toBeGreaterThanOrEqual(18);
    }
  });

  it('presses a key with and without Shift as one key, and a modifier two presses share only after it came up (F270)', async () => {
    // `a` then `A` were two keys: a key interval and no wait for the key's
    // release. `A` then `B` waited for neither key, and Shift went down
    // again as it came up.
    for (const each of SEEDS.slice(0, 8)) {
      const keys: [string, string, number][] = [];
      let now = () => 0;
      const parts = rig({
        hand: each,
        onKey: (key) => keys.push(['down', key, now()]),
        onKeyUp: (key) => keys.push(['up', key, now()]),
      });
      now = parts.elapsed;
      for (const key of ['a', 'A', 'B', 'b', 'C']) {
        await parts.human.press(key);
      }
      await parts.human.type('Dx', { typos: false });
      await parts.human.press('E');
      const at = (action: string, key: string) =>
        keys.filter(([what, which]) => what === action && which === key).map(([, , when]) => when);
      const [aDown = 0] = at('down', 'a');
      const [aUp = 0] = at('up', 'a');
      const shiftDowns = at('down', 'Shift');
      const shiftUps = at('up', 'Shift');
      // `A` after `a`: the same key tapped again, a moment after it came up.
      expect((shiftDowns[0] ?? 0) - aDown).toBeGreaterThanOrEqual(
        HUMAN_BOUNDS.keyRepeatMs[0] - 0.11,
      );
      expect((shiftDowns[0] ?? 0) - aUp).toBeGreaterThanOrEqual(REPRESS_MS[0] - 0.11);
      // Every Shift goes down a moment after the last one came up: `B`
      // after `A`, `C` after `b`, the text's `D`, and `E` after the text.
      expect(shiftDowns).toHaveLength(5);
      for (let index = 1; index < shiftDowns.length; index += 1) {
        expect((shiftDowns[index] ?? 0) - (shiftUps[index - 1] ?? 0)).toBeGreaterThanOrEqual(
          REPRESS_MS[0] - 0.11,
        );
      }
      // `b` after `B`: one key again, as for `A` after `a`.
      const [bDown = 0] = at('down', 'b');
      const [capitalBDown = 0] = at('down', 'B');
      expect(bDown - capitalBDown).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyRepeatMs[0] - 0.11);
    }
  });

  it('takes the time a hand takes from the mouse to the keyboard, and keeps a typist’s gap after typing (the review of #115)', async () => {
    // The first arrow of a select followed its click within milliseconds:
    // no hand goes from the mouse to the keys that fast. A press right
    // after a typed text followed its last key with no gap.
    const keys: [string, number][] = [];
    let now = () => 0;
    const { human, elapsed } = rig({
      boxes: { '#s': { x: 300, y: 200, width: 120, height: 30 } },
      onKey: (key) => keys.push([key, now()]),
    });
    now = elapsed;
    await human.click('#s');
    const clicked = elapsed();
    await human.press('ArrowDown');
    const [, arrow] = keys.at(-1) ?? ['', 0];
    expect(arrow - clicked).toBeGreaterThanOrEqual(HUMAN_BOUNDS.handTravelMs[0] - 0.11);
    expect(arrow - clicked).toBeLessThanOrEqual(HUMAN_BOUNDS.handTravelMs[1] + 50);
    // Typing after a click, too.
    await human.click('#s');
    const again = elapsed();
    await human.type('ok', { typos: false });
    const first = keys.find(([key, at]) => key === 'o' && at > again);
    expect((first?.[1] ?? 0) - again).toBeGreaterThanOrEqual(HUMAN_BOUNDS.handTravelMs[0] - 0.11);
    // A key right after the text keeps a key interval from its last key.
    const [, typed] = keys.at(-1) ?? ['', 0];
    await human.press('Enter');
    const [enter, pressed] = keys.at(-1) ?? ['', 0];
    expect(enter).toBe('Enter');
    expect(pressed - typed).toBeGreaterThanOrEqual(HUMAN_BOUNDS.keyIntervalMs[0] - 0.11);
    // And the same persona and seed draw the same, whatever the clock said.
    const replay = rig({ boxes: { '#s': { x: 300, y: 200, width: 120, height: 30 } } });
    await replay.human.click('#s');
    await replay.human.press('ArrowDown');
    await replay.human.click('#s');
    await replay.human.type('ok', { typos: false });
    await replay.human.press('Enter');
    expect(replay.elapsed()).toBeCloseTo(elapsed(), 6);
  });

  it('lets a modifier up when a key of a chord is refused', async () => {
    const { human, log } = rig({ refuse: 'ArrowLeft' });
    await expect(human.chord(['Alt'], 'ArrowLeft')).rejects.toThrow(/refused ArrowLeft/);
    expect(log).toEqual(['key Alt', 'keyup Alt']);
  });

  it('stops typing at the next key once told to, and lets every key up first', async () => {
    // A step whose budget ran out: nothing more goes down, nothing stays down.
    const stop = new AbortController();
    const { human, log } = rig({
      onKey: (key) => {
        if (key === 'o') {
          stop.abort();
        }
      },
    });
    await expect(
      human.type('Hello you, how are you', { typos: false, signal: stop.signal }),
    ).rejects.toMatchObject({ name: 'BehaviorError', reason: 'stopped' });
    const presses = log.filter((entry) => entry.startsWith('key '));
    expect(presses.at(-1)).toBe('key o');
    expect(log).not.toContain('key y');
    // Every key that went down came up, Shift with the rest, before the
    // lent keys were given back.
    const count = (prefix: string) =>
      log.filter((entry) => entry.startsWith(prefix)).map((entry) => entry.split(' ')[1]);
    expect(count('keyup ').sort()).toEqual(count('key ').sort());
    expect(log.at(-1)).toMatch(/^unprepare @/);
    // A signal already aborted touches nothing at all: no key, and no
    // lending or giving back that could take another typing's keys.
    const none = rig();
    await expect(
      none.human.type('abc', { typos: false, signal: AbortSignal.abort() }),
    ).rejects.toMatchObject({ reason: 'stopped' });
    expect(none.log).toEqual([]);
  });

  it('lets Shift and AltGr up when typing stops while they are held', async () => {
    for (const [text, layout, at, modifier] of [
      ['aBCd', usLayout, 'B', 'Shift'],
      ['a@@b', germanLayout, '@', 'AltGraph'],
    ] as const) {
      const stop = new AbortController();
      const { human, log } = rig({
        layout,
        onKey: (key) => {
          if (key === at) {
            stop.abort();
          }
        },
      });
      await expect(human.type(text, { typos: false, signal: stop.signal })).rejects.toMatchObject({
        reason: 'stopped',
      });
      expect(log.filter((entry) => entry.startsWith('key '))).toEqual([
        'key a',
        `key ${modifier}`,
        `key ${at}`,
      ]);
      const up = log.indexOf(`keyup ${modifier}`);
      expect(up).toBeGreaterThan(log.indexOf(`key ${at}`));
      expect(log.indexOf(`keyup ${at}`)).toBeGreaterThan(log.indexOf(`key ${at}`));
      expect(log.at(-1)).toMatch(/^unprepare @/);
      expect(up).toBeLessThan(log.length - 1);
    }
  });

  it('does not stop between a dead key and its letter', async () => {
    // A stop there would leave the browser composing: the letter still
    // comes, and typing stops after it.
    const stop = new AbortController();
    const { human, log } = rig({
      layout: germanLayout,
      onKey: (key) => {
        if (key === 'Dead:acute') {
          stop.abort();
        }
      },
    });
    await expect(human.type('xé yz', { typos: false, signal: stop.signal })).rejects.toMatchObject({
      reason: 'stopped',
    });
    expect(log.filter((entry) => entry.startsWith('key '))).toEqual([
      'key x',
      'key Dead:acute',
      'key e',
    ]);
    expect(log.at(-1)).toMatch(/^unprepare @/);
  });

  it('presses a letter its layout lacks as it types one: dead key and letter, or a lent key', async () => {
    const { human, log } = rig({ layout: germanLayout });
    await human.press('é');
    expect(log.filter((entry) => /^(key|keyup|prepare|unprepare) /.test(entry))).toEqual([
      expect.stringMatching(/^prepare é @/),
      'key Dead:acute',
      'keyup Dead:acute',
      'key e',
      'keyup e',
      expect.stringMatching(/^unprepare @/),
    ]);
    const lent = rig({ layout: germanLayout });
    await lent.human.press('ж');
    expect(lent.log[0]).toMatch(/^prepare ж @/);
    expect(lent.log).toContain('key ж');
    // A key the layout has goes as before, without lending anything.
    const plain = rig({ layout: germanLayout });
    await plain.human.press('Enter');
    expect(plain.log).toEqual(['key Enter', 'keyup Enter']);
    expect(plain.human.counts.keys).toBe(1);
  });

  it('dwells for the time asked, with an idle hand that moves a little, or does not', async () => {
    const active = rig();
    await active.human.dwell(40_000, { wander: true });
    expect(active.elapsed()).toBeGreaterThanOrEqual(40_000);
    expect(active.elapsed()).toBeLessThan(42_000);
    expect(active.human.counts.wanders).toBeGreaterThanOrEqual(2);
    expect(active.log.every((entry) => entry.startsWith('move'))).toBe(true);
    const still = rig();
    await still.human.dwell(9000, { wander: false });
    expect(still.elapsed()).toBe(9000);
    expect(still.log).toEqual([]);
    expect(still.human.drawDwell()).toBeGreaterThan(599);
  });
});

describe('a hand that comes over the page of a visit (F724)', () => {
  const comes = { wander: true, comes: true } as const;
  /** When the moves of a log came, after the rig's start. */
  const times = (log: readonly string[]) =>
    log
      .filter((line) => line.startsWith('move'))
      .map((line) => Number(line.slice(line.indexOf('@') + 1)) - 1000);

  it.each([500, 2000, 3000])(
    'does so once in a dwell of %i ms, at a time of its own',
    async (ms) => {
      const began = new Set<number>();
      for (let visit = 0; visit < 60; visit += 1) {
        const { human, log, elapsed } = rig({ hand: visit.toString(16).padStart(64, '0') });
        await human.aside(stream(`visit:${visit}`), () => human.dwell(ms, comes));
        expect(human.counts).toMatchObject({ moves: 1, wanders: 0, clicks: 0, notches: 0 });
        const [first = 0, last = 0] = [times(log)[0], times(log).at(-1)];
        // It begins within the dwell, which ends when it would, or with the movement.
        expect(first).toBeGreaterThan(33);
        expect(first).toBeLessThan(ms + 20);
        expect(elapsed()).toBeGreaterThanOrEqual(ms);
        expect(elapsed()).toBeLessThanOrEqual(Math.max(ms, last) + 1);
        began.add(Math.round(first));
      }
      expect(began.size).toBeGreaterThan(40);
    },
  );

  it('moves over the page though the mouse rests over it already, and wanders after that', async () => {
    const { human, log } = rig();
    await human.dwell(40_000, comes);
    expect(human.counts.wanders).toBeGreaterThanOrEqual(2);
    expect(human.counts.moves).toBe(human.counts.wanders + 1);
    expect(log.every((line) => line.startsWith('move'))).toBe(true);
  });

  it('does not come again to a page it scrolled, and does to the next document', async () => {
    const [plain, asked] = [rig(), rig()];
    for (const [{ human }, how] of [
      [plain, { wander: true }],
      [asked, comes],
    ] as const) {
      await human.scrollTo(0.5);
      await human.dwell(3000, how);
    }
    // Nothing is drawn for it either: the visit is the same to the last move.
    expect(asked.log).toEqual(plain.log);
    const { moves } = asked.human.counts;
    asked.human.onNewPage();
    await asked.human.dwell(3000, comes);
    expect(asked.human.counts.moves).toBe(moves + 1);
  });

  it('comes at a time of its own before the wheel, too, once to each document', async () => {
    const began = new Set<number>();
    for (let visit = 0; visit < 40; visit += 1) {
      const read = async (scrollHeight: number) => {
        const { human, log } = rig({ scrollHeight });
        await human.aside(stream(`visit:${visit}`), () =>
          human.scrollTo(0.4, 60_000, undefined, { comes: true }),
        );
        return { human, log };
      };
      const { human, log } = await read(4000);
      const [first = 0] = times(log);
      expect(first).toBeGreaterThanOrEqual(33 + HUMAN_BOUNDS.thinkingMs[0]);
      expect(first).toBeLessThan(33 + HUMAN_BOUNDS.thinkingMs[1] + 20);
      expect(log.findIndex((line) => line.startsWith('wheel'))).toBeGreaterThan(0);
      expect(human.counts.moves).toBe(1);
      // One seed gives one visit, and a page without a wheel to turn has it the same.
      expect((await read(4000)).log).toEqual(log);
      expect(times((await read(800)).log)[0]).toBe(first);
      began.add(Math.round(first));
    }
    expect(began.size).toBeGreaterThan(30);
    // Another document that came between two turns of the wheel is come to in the same way.
    const { human, log, elapsed } = rig();
    let left = 0;
    await human.scrollTo(
      0.4,
      60_000,
      () => {
        if (left === 0 && human.counts.notches > 0) {
          human.onNewPage();
          left = elapsed();
          return Promise.resolve(true);
        }
        return Promise.resolve(false);
      },
      { comes: true },
    );
    expect(times(log).find((at) => at > left)).toBeGreaterThan(left + HUMAN_BOUNDS.thinkingMs[0]);
    expect(human.counts.moves).toBe(2);
  });

  it('closes what came in front of the page before it comes, and then moves over it', async () => {
    for (const scrolls of [true, false]) {
      const closed: number[] = [];
      const seen = rig({
        cover: {
          on: () => false,
          lifted: () => Promise.resolve(),
          random: () => stream('cover'),
          // It came while the hand waited.
          cleared: () => {
            closed.push(seen.elapsed());
            return Promise.resolve(closed.length === 1);
          },
        },
      });
      const plain = rig();
      for (const { human } of [seen, plain]) {
        await (scrolls
          ? human.scrollTo(0.4, 60_000, undefined, { comes: true })
          : human.dwell(3000, comes));
      }
      const [first = Number.NaN] = closed;
      expect(first).toBeGreaterThan(HUMAN_BOUNDS.thinkingMs[0]);
      expect(times(seen.log)[0]).toBeGreaterThanOrEqual(first);
      // The hand's own draws stay what they were.
      expect(seen.log).toEqual(plain.log);
    }
  });

  it('dwells in full behind a window that stays', async () => {
    const { human, elapsed } = rig({
      inTheWay: { shown: () => Promise.resolve(true), key: 'Escape' },
    });
    // The looks at the window are on the clock of the machine.
    vi.useFakeTimers();
    try {
      const dwelt = human.dwell(20_000, comes);
      await vi.advanceTimersByTimeAsync(60_000);
      await dwelt;
    } finally {
      vi.useRealTimers();
    }
    expect(human.counts.moves).toBeGreaterThan(0);
    expect(elapsed()).toBeGreaterThanOrEqual(20_000);
    await expect(human.scrollTo(0.4)).rejects.toMatchObject({ reason: 'window_stays' });
  });

  it('moves though the mouse rests where it would have gone', async () => {
    const first = rig();
    await first.human.dwell(3000, comes);
    const [x = 0, y = 0] = (first.log.at(-1)?.split(' ')[1] ?? '').split(',').map(Number);
    const again = rig({ pointer: { x, y } });
    await again.human.dwell(3000, comes);
    expect(again.human.counts.moves).toBe(1);
  });

  it('stays away where it was not asked to come, and where nobody stays', async () => {
    const { human, log } = rig();
    await human.dwell(3000, { wander: true });
    await human.dwell(3000, { wander: false });
    await human.dwell(0, comes);
    expect(log).toEqual([]);
  });
});

describe('a stretch of input set aside (F89)', () => {
  it('draws from its own stream, and the request’s stream goes on where it left off', async () => {
    const box = { x: 700, y: 300, width: 140, height: 40 };
    // The same page, read with and without a click aside before it.
    const plain = rig({ boxes: { '#go': box } });
    const asideRig = rig({ boxes: { '#go': box } });
    await asideRig.human.aside(stream('consent:other'), () => asideRig.human.click('#go'));
    expect(plain.human.drawDwell()).toBe(asideRig.human.drawDwell());
    // A failure aside gives the stream back too.
    await expect(
      asideRig.human.aside(stream('consent:failing'), () => Promise.reject(new Error('gone'))),
    ).rejects.toThrow('gone');
    expect(plain.human.drawThinking()).toBe(asideRig.human.drawThinking());
    // What follows starts from where the click left the pointer, so its
    // paths and flicks are its own; the click aside was input all the same.
    expect(asideRig.human.counts.clicks).toBe(1);
  });

  it('asks between two turns of the wheel and looks again after what was done there', async () => {
    const quiet = rig();
    const asked: number[] = [];
    expect(
      await quiet.human.scrollTo(0.5, Number.POSITIVE_INFINITY, () => {
        asked.push(quiet.scrollY());
        return Promise.resolve(false);
      }),
    ).toBe('depth');
    // Asked before every flick; a hook that does nothing changes nothing.
    const plain = rig();
    await plain.human.scrollTo(0.5);
    expect(quiet.log).toEqual(plain.log);
    expect(asked.length).toBeGreaterThan(1);
    // One that acted once is asked again before the next turn.
    const acting = rig();
    let calls = 0;
    expect(
      await acting.human.scrollTo(0.5, Number.POSITIVE_INFINITY, () => {
        calls += 1;
        return Promise.resolve(calls === 2);
      }),
    ).toBe('depth');
    expect(calls).toBe(asked.length + 1);
  });
});
