/**
 * What the behavior engine needs from the outside: a mouse and a keyboard
 * to send input to, a page to look at, and a clock.
 *
 * The device is the display's own (XTEST on the context's X server): the
 * browser gets input the way it gets it from hardware, on both engines
 * alike. The page surface is the one thing each engine supplies.
 */

import type { InTheWay } from './close-by-hand.js';
import type { ElementLook, PressAsk } from './look.js';

/** A point in pixels. */
export interface Point {
  readonly x: number;
  readonly y: number;
}

/** A rectangle in pixels of the viewport. */
export interface Box {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

/** A mouse button. */
export type PointerButton = 'left' | 'middle' | 'right';

/** Which modifier keys the layout needs for a key, and whether it has the key at all. */
export interface KeyLevels {
  readonly shift: boolean;
  readonly altGr: boolean;
  /** False when no key of the layout produces the character: the device then lends it a key. */
  readonly onLayout: boolean;
  /**
   * The physical key the character is typed on (on an X display, its key
   * code): characters on one key, on any of its levels (`5` and `%`, `q`
   * and `@` with AltGr), share it, and so do characters the device lends
   * one spare key to. `null` where the device cannot say.
   */
  readonly keycode: number | null;
  /**
   * Where the layout has no key for the character but a dead key that
   * makes it from a letter it has (`é` on the German layout: `´`, then
   * `e`), the two keys typed for it; `null` otherwise. A person types such
   * a character so, and the page sees the keys a real keyboard sends.
   */
  readonly compose: { readonly dead: string; readonly base: string } | null;
  /**
   * For a letter, the letters on the keys next to its key, on the same
   * level (a capital's are capitals): the keys a finger slips onto for a
   * typo on this keyboard (QA round four typing-04). Absent or empty where
   * the device cannot say, or for anything but a letter of the layout's
   * letter keys: such a character is typed without typos.
   */
  readonly neighbours?: string;
}

/** What one `prepare` holds: the characters it holds a lent key for. */
export interface Lending {
  readonly characters: readonly string[];
}

/** A press that was not sent: a window or a tab came in front of the page meanwhile (F282). */
export class InputCovered extends Error {
  override readonly name = 'InputCovered';
}

/** The mouse and the keyboard of one display. Coordinates are pixels of the screen. */
export interface InputDevice {
  /** Size of the screen in pixels. */
  readonly screen: { readonly width: number; readonly height: number };
  pointerPosition(): Promise<Point>;
  pointerMove(x: number, y: number): Promise<void>;
  buttonDown(button: PointerButton): Promise<void>;
  buttonUp(button: PointerButton): Promise<void>;
  /** Turns the wheel by one notch. */
  wheelNotch(direction: 'up' | 'down' | 'left' | 'right'): Promise<void>;
  /**
   * What a key needs on this keyboard. A key is one character, or a name
   * as `KeyboardEvent.key` writes it (`Enter`, `Backspace`, `Shift`, …).
   */
  levelsOf(key: string): KeyLevels;
  /**
   * Gets the keyboard ready for a text before its first key goes down: a
   * character the layout has no key for, nor a dead key, is lent a key of
   * its own now, so that no press of it waits for the keyboard to change
   * (QA round three, browser-07). `levelsOf` then names that key. A
   * lending that fails half way gives back what it lent before it throws.
   *
   * @returns what this call holds, to give back with `unprepare`.
   */
  prepare(text: string): Promise<Lending>;
  /**
   * Gives back what one `prepare` lent, once its text's last key is up. A
   * key another call still holds stays lent: two typings that overlap (one
   * stopped late, a retry) never take each other's keys away.
   */
  unprepare(lending: Lending): Promise<void>;
  /**
   * Presses a key. Modifiers are keys too and are pressed by the caller.
   *
   * @param covered asked right before the press goes out, with nothing waited for between.
   * @throws InputCovered where that says so: nothing went out.
   */
  keyDown(key: string, covered?: () => boolean): Promise<void>;
  keyUp(key: string): Promise<void>;
  /**
   * The browser's own window to choose a file in, where the device keeps the
   * persona's input from it: while it is shown, a button, a key or a notch
   * throws {@link InputCovered}, but for the key that closes it.
   */
  readonly inTheWay?: InTheWay | undefined;
  /** Waits until everything sent has been handled, and throws for anything the display refused. */
  flush(): Promise<void>;
  close(): Promise<void>;
}

/**
 * What came of the keys a page was to hear. `heard`: exactly the first
 * `count` of them; `moved` says whether the element they went to has the
 * focus no more, `changed` whether what is in it, or selected in it, is
 * another than what the keys made of it, or may be: the next letter would go
 * wrong. `doubt` says that the page heard a key whose letter may not have
 * gone in all the same: typed again, the page would hear that key twice
 * (F357). `gone`: their document is there no more.
 * `list`: they went to a `select`, whose open list takes keys no page hears
 * of. `unknown`: nobody can tell, or others came between.
 */
export type HeardKeys =
  | {
      readonly is: 'heard';
      readonly count: number;
      readonly moved: boolean;
      readonly changed: boolean;
      readonly doubt?: boolean;
    }
  | { readonly is: 'gone' | 'list' | 'unknown' };

/**
 * Hears which keys the open page was given (F282): a browser that builds a
 * window gives a key it had not read yet to that one, or to none. Never
 * fails, and never says which keys it heard: a text can be a secret.
 */
export interface KeyEar {
  /** Hears the keys from now on, for the element that has the focus, and those of no typing before. */
  begin(): Promise<Hearing>;
  /**
   * Within how many milliseconds of a key the browser has told of whatever
   * could have taken it. A text during which nothing came waits for the
   * page's answer no longer than that after its last key; absent where the
   * browser may tell later.
   */
  readonly toldWithinMs?: number;
}

/** The keys of one typing, as {@link KeyEar} hears them. */
export interface Hearing {
  /**
   * @param keys all that were sent since, in order, as `KeyboardEvent.key` has them (the letter
   *   after an accent is the letter alone); `null` for any that gives a character.
   * @param sure how many of the first went out so long before anything came in front that they
   *   surely reached the page with their letters; none unless said.
   */
  heard(keys: readonly (string | null)[], sure?: number): Promise<HeardKeys>;
  /**
   * Notes what is in the field before a wrong key goes there. What it gives
   * says later whether the field changed since: one that takes no such sign
   * shows none (F532). Yes also where nobody can tell.
   */
  slip?(): Promise<() => Promise<boolean>>;
  /** Hears no more, and forgets what it heard. Waits for nothing. */
  end(): void;
}

/** Where the page is and how far it is scrolled. */
export interface SurfaceMetrics {
  /** The top left corner of the viewport on the screen. */
  readonly origin: Point;
  /** Size of the viewport. */
  readonly viewport: { readonly width: number; readonly height: number };
  readonly scrollY: number;
  /** Height of the whole document. */
  readonly scrollHeight: number;
  /** The box the page is read in, where the document itself does not scroll (F530). */
  readonly box?: ScrollBox | null;
}

/** A box that fills its page's window and scrolls in place of the document. */
export interface ScrollBox {
  /** The part of it the window shows, in viewport pixels. */
  readonly over: Box;
  /** How far it is scrolled, from its top. */
  readonly at: number;
  /** How far it can be. */
  readonly end: number;
}

/**
 * The page as the behavior engine sees it. Every method only reads, and
 * reads in a way the page cannot notice (the driver's isolated world).
 */
export interface PageSurface {
  metrics(): Promise<SurfaceMetrics>;
  /**
   * Whether the wheel, turned at each of these points of the window, scrolls
   * the page (or the box it is read in), and not something else there (F530).
   */
  wheelReaches?(points: readonly Point[]): Promise<readonly boolean[]>;
  /** Words of text inside the viewport right now. */
  visibleWords(): Promise<number>;
  /**
   * The box of what a visit looks for by a name of its own (the link it
   * clicks, a control of a consent dialog), in viewport pixels; `null`
   * where a reader sees none. Such a caller looks at what lies there itself.
   */
  boxOf(selector: string): Promise<Box | null>;
  /**
   * The first element a CSS selector matches, as a person sees it; `null`
   * where none does, or where the page is about to be another.
   *
   * @param at a point of the window to say of whether a press there is for the element.
   */
  look(selector: string, at: Point | null): Promise<ElementLook | null>;
  /** Asks what became of the press after the last look at a point, as {@link pressExpression} says. */
  press(ask: PressAsk): Promise<boolean | null>;
  /**
   * Whether the browser has asked for the next page and may answer from there
   * only, as Chrome does. Absent where that is not known.
   */
  goesOn?(): boolean;
  /**
   * Waits until the page has drawn two frames, at most `limitMs`. A
   * browser hands a page its pointer moves and its wheel with the frames
   * it draws, and loses what came while it drew none.
   *
   * @returns false when the limit came first.
   */
  painted(limitMs: number): Promise<boolean>;
  /**
   * Waits until the browser gives the page what the hand does, for a
   * bounded time, and never fails (F421). Chrome keeps the page before on
   * the screen until a new document has painted something, for about half a
   * second at most, and drops the moves, presses and keys that come
   * meanwhile. Absent where the browser drops none.
   */
  heeded?(): Promise<void>;
}

/** Time, injectable so that tests do not wait. */
export interface Clock {
  now(): number;
  sleep(ms: number): Promise<void>;
}

/** The real clock. */
export const systemClock: Clock = {
  now: () => performance.now(),
  sleep: (ms) => new Promise((resolve) => setTimeout(resolve, Math.max(0, ms))),
};
