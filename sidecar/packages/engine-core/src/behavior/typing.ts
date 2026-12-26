import type { SeededRandom } from '../seeded-random.js';

import type { KeyLevels } from './device.js';
import { HUMAN_BOUNDS, type MotorProfile } from './profile.js';

/** One key going down or up, `t` milliseconds after typing began. */
export interface KeyAction {
  readonly t: number;
  readonly action: 'down' | 'up';
  /** One character, or a key name (`Shift`, `AltGraph`, `Backspace`, …). */
  readonly key: string;
  /** Whether it is a wrong key, which the next `Backspace` takes back. */
  readonly slip?: true;
}

/** A planned stretch of typing. */
export interface TypingPlan {
  /** Every key action in the order it is sent. */
  readonly actions: readonly KeyAction[];
  /** How many wrong characters are typed and taken back. */
  readonly typos: number;
  /** Milliseconds until the last key is up. */
  readonly duration: number;
}

/** What the planner asks of a keyboard: which modifiers a key needs. */
export type LevelsOf = (key: string) => KeyLevels;

const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));

/**
 * Milliseconds between a key going up and the same key going down again,
 * where the next character is on the key still held (F202): the finger
 * lifts it and presses again. Even after the longest hold (160 ms) the
 * second press stays inside the spec's 220 ms between two presses.
 */
export const REPRESS_MS: readonly [number, number] = [15, 45];

/**
 * Milliseconds from one key press to the next, drawn around the persona's
 * own median inside the spec's 60 to 220 ms: drawn again outside them, so
 * that none piles up on a bound (F270: clamped, a share of a fast or a
 * slow hand's intervals were exactly 60 or 220 ms).
 */
export function drawKeyInterval(profile: MotorProfile, random: SeededRandom): number {
  return drawInside(
    random,
    profile.typing.interval,
    profile.typing.sigma,
    HUMAN_BOUNDS.keyIntervalMs,
  );
}

/**
 * A log-normal draw inside its bounds: drawn again while it falls outside
 * them (at most eight times, then the median), so that no share of a
 * persona's draws piles up on a bound as a clamp would put it there.
 */
function drawInside(
  random: SeededRandom,
  median: number,
  sigma: number,
  [min, max]: readonly [number, number],
): number {
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const value = random.logNormal(median, sigma);
    if (value >= min && value <= max) {
      return value;
    }
  }
  return clamp(median, min, max);
}

/**
 * Milliseconds from one press of a key to the next press of the same key
 * tapped again (a `select`'s arrows): around the persona's median key
 * interval plus 70 ms (175 to 255 ms), inside `HUMAN_BOUNDS.keyRepeatMs`.
 * One finger tapping one key repeats at 3 to 7 a second, not at a typist's
 * pace (the review of #115: 20 arrows at 9.5 a second).
 */
export function drawKeyRepeat(profile: MotorProfile, random: SeededRandom): number {
  return drawInside(random, profile.typing.interval + 70, 0.15, HUMAN_BOUNDS.keyRepeatMs);
}

/**
 * Milliseconds from the hand's last pointer input to its first key, as it
 * goes from the mouse to the keyboard: around 330 to 560 ms, the slower
 * the persona's Fitts intercept (the time it takes to start a movement),
 * inside `HUMAN_BOUNDS.handTravelMs`.
 */
export function drawHandTravel(profile: MotorProfile, random: SeededRandom): number {
  const median = 330 + (profile.fitts.a - 90) * 2.3;
  return drawInside(random, median, 0.25, HUMAN_BOUNDS.handTravelMs);
}

/**
 * The physical key a character is typed on: the keyboard's own key, so
 * that every character on one key, on any of its levels, is one key (`5`
 * and `%`, `q` and `@` with AltGr; QA round three, browser-06). Where the
 * keyboard cannot say, a letter and its capital share one and other
 * characters are told apart by what they are. A character the layout
 * lacks is told apart by what it is too, whichever key it is lent: a key
 * of its own before the text, or the one key lent at the press, which
 * depends on how many spare keys are free at that moment (another typing's
 * may be on their way back, F252). The plan, and the draws it makes, do not
 * depend on that (the review of #115).
 */
export const physicalKey = (key: string, levels: KeyLevels): string =>
  levels.keycode !== null && levels.onLayout
    ? `keycode:${levels.keycode}`
    : `char:${Array.from(key).length === 1 ? key.toLowerCase() : key}`;

/**
 * Plans the keys of a text: when each goes down and up.
 *
 * Every interval between two key presses lies inside the spec's 60 to
 * 220 ms, around the persona's own median. A key stays down for the
 * persona's hold time, so a fast typist's keys overlap as real ones do.
 * `Shift` and `AltGr` are keys with their own timing, held across
 * neighbouring characters that need them. With `typos`, a letter is now
 * and then replaced by a key next to it on the persona's keyboard, as the
 * keyboard names them (`KeyLevels.neighbours`; a keyboard that names none
 * makes no typos), noticed after a moment, deleted with `Backspace` and
 * typed again. A line break is one `Enter`, `\r\n` too.
 *
 * A key is up before it goes down again (F202): where the next character
 * is on the key still held, on any of its levels (a doubled letter, `5`
 * then `%`, `q` then `@`), its press waits until a moment after the
 * release, as a finger must lift the key first. A key pressed while it is
 * down sends nothing on a real keyboard, and the X display drops such a
 * press too. Only those presses move, and the moment is drawn only for
 * them, so a plan without one is the plan it was.
 *
 * A character the layout has no key for but makes with a dead key (`é`
 * on the German layout) is typed as a person types it: the dead key, then
 * the letter, two keystrokes with an interval between them like any other.
 */
export function planTyping(
  text: string,
  levelsOf: LevelsOf,
  profile: MotorProfile,
  random: SeededRandom,
  options: { readonly typos: boolean },
): TypingPlan {
  const actions: KeyAction[] = [];
  const held = { shift: false, altGr: false };
  // Not at zero: a modifier may have to go down before the first key.
  let now = random.uniform(100, 160);
  let typos = 0;
  // A modifier never changes before the previous key is down, or that key would get it.
  let lastPress = 0;
  // When each key last goes up (F202).
  const upAt = new Map<string, number>();

  const interval = () => drawKeyInterval(profile, random);
  const hold = () => clamp(random.normal(profile.typing.hold, 14), 35, 160);
  const emit = (t: number, action: 'down' | 'up', key: string, slip = false) => {
    actions.push({ t: Math.round(t * 10) / 10, action, key, ...(slip ? { slip } : {}) });
  };
  const modifier = (name: 'shift' | 'altGr', key: string, wanted: boolean) => {
    if (held[name] === wanted) {
      return;
    }
    if (wanted) {
      // The modifier goes down a little before the key it is for.
      const lead = random.uniform(35, 95);
      let at = Math.max(lastPress, now - lead);
      // Not before a moment after it last came up (F270): the key it is
      // for comes as long after it as it would have.
      const up = upAt.get(key);
      if (up !== undefined && at < up + REPRESS_MS[0]) {
        at = up + random.uniform(REPRESS_MS[0], REPRESS_MS[1]);
        now = Math.max(now, at + lead);
      }
      emit(at, 'down', key);
    } else {
      const at = Math.max(lastPress, now - random.uniform(5, 30));
      emit(at, 'up', key);
      upAt.set(key, at);
    }
    held[name] = wanted;
  };
  const stroke = (key: string, slip = false) => {
    const levels = levelsOf(key);
    const physical = physicalKey(key, levels);
    const up = upAt.get(physical);
    if (up !== undefined && now <= up) {
      now = up + random.uniform(REPRESS_MS[0], REPRESS_MS[1]);
    }
    modifier('shift', 'Shift', levels.shift);
    modifier('altGr', 'AltGraph', levels.altGr);
    emit(now, 'down', key, slip);
    const release = now + hold();
    emit(release, 'up', key);
    upAt.set(physical, release);
    lastPress = now;
    return release;
  };

  let end = 0;
  let previous = '';
  for (const typed of text) {
    // `\r\n` is one line break, one `Enter`, as a person types it
    // (typing-02); a `\r` or a `\n` alone is one too.
    const after = previous;
    previous = typed;
    if (typed === '\n' && after === '\r') {
      continue;
    }
    const code = typed.codePointAt(0);
    const character = code === 0x0a || code === 0x0d ? 'Enter' : code === 0x09 ? 'Tab' : typed;
    // A character the layout makes with a dead key is its two keys, each
    // a keystroke of its own (browser-07).
    const levels = levelsOf(character);
    const { compose } = levels;
    if (compose !== null) {
      end = Math.max(end, stroke(compose.dead));
      now += interval();
      end = Math.max(end, stroke(compose.base));
      now += interval();
      continue;
    }
    // The wrong key is one next to the right one on the persona's
    // keyboard, on the same level: a capital's slip is a capital
    // (typing-04).
    const wrong = options.typos ? Array.from(levels.neighbours ?? '') : [];
    if (wrong.length > 0 && random.chance(profile.typing.typoRate)) {
      const slip = wrong[random.integer(0, wrong.length - 1)] ?? character;
      typos += 1;
      end = Math.max(end, stroke(slip, true));
      now += random.uniform(profile.typing.correctionPause[0], profile.typing.correctionPause[1]);
      end = Math.max(end, stroke('Backspace'));
      now += interval();
    }
    end = Math.max(end, stroke(character));
    now += interval();
  }
  if (held.shift) {
    emit(end + random.uniform(10, 60), 'up', 'Shift');
  }
  if (held.altGr) {
    emit(end + random.uniform(10, 60), 'up', 'AltGraph');
  }
  // Keys overlap, so releases are planned out of order; they are sent in time order.
  const ordered = actions
    .map((action, index) => ({ action, index }))
    .sort((a, b) => a.action.t - b.action.t || a.index - b.index)
    .map((entry) => entry.action);
  return { actions: ordered, typos, duration: ordered.at(-1)?.t ?? 0 };
}

/**
 * The intervals between consecutive key presses of a plan. Modifiers are
 * left out, and so is the pause before a `Backspace`: noticing a typo is
 * a reaction, not typing cadence.
 */
export function keyIntervals(actions: readonly KeyAction[]): number[] {
  const presses = actions.filter(
    (action) => action.action === 'down' && action.key !== 'Shift' && action.key !== 'AltGraph',
  );
  const intervals: number[] = [];
  for (let index = 1; index < presses.length; index += 1) {
    const current = presses[index];
    const previous = presses[index - 1];
    if (current !== undefined && previous !== undefined && current.key !== 'Backspace') {
      intervals.push(current.t - previous.t);
    }
  }
  return intervals;
}
