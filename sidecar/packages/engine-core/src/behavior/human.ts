import type { SeededRandom } from '../seeded-random.js';

import { closeByHand } from './close-by-hand.js';
import {
  systemClock,
  type Box,
  type Clock,
  InputCovered,
  type HeardKeys,
  type Hearing,
  type InputDevice,
  type KeyEar,
  type Lending,
  type PageSurface,
  type Point,
  type SurfaceMetrics,
} from './device.js';
import { PARTS_FROM_MIDDLE, boxOfPart, partOf, type ElementLook, type Turn } from './look.js';
import { planClickPoint, planMove, planWander, type PointerPath } from './mouse.js';
import {
  DEFAULT_TEMPO,
  drawEmptyTabLook,
  drawPacedDwell,
  drawThinking,
  MAX_REDRAWS,
  type DwellPace,
  type Tempo,
} from './pace.js';
import { InputRevoked, currentGrant } from './input-gate.js';
import type { MotorProfile } from './profile.js';
import { ASSUMED_NOTCH_PX, drawDwell, planFlick, readingPause, scrollsBack } from './scroll.js';
import { TAB_LEFT, TAB_LOOK_AFTER_MS, leftByTab } from './tab-left.js';
import {
  REPRESS_MS,
  drawHandTravel,
  drawKeyInterval,
  drawKeyRepeat,
  physicalKey,
  planTyping,
  type KeyAction,
} from './typing.js';

/** The modifiers a plan holds as it comes to a place, in the order they went down. */
function heldBefore(actions: readonly KeyAction[], place: number): string[] {
  const held: string[] = [];
  for (const { action, key } of actions.slice(0, place)) {
    if (key !== 'Shift' && key !== 'AltGraph') {
      continue;
    }
    if (action === 'down') {
      held.push(key);
    } else {
      held.splice(held.indexOf(key), 1);
    }
  }
  return held;
}

/** What a hand goes to an element for: to rest on it, to press it, or to press where a text goes in. */
type Purpose = 'point' | 'press' | 'type';

/** Whether the pointer is where a hand that goes to an element for that wants it. */
function cameTo(look: ElementLook, to: Purpose): boolean {
  return look.on || (to === 'point' && look.through);
}

/** The behavior engine could not do what was asked of it on this page. */
export class BehaviorError extends Error {
  override readonly name = 'BehaviorError';

  constructor(
    readonly reason:
      | 'browser_over'
      | 'element_covered'
      | 'element_disabled'
      | 'element_not_found'
      | 'element_not_reachable'
      | 'element_not_shown'
      | 'stopped'
      | 'tab_left'
      | 'unheard'
      | 'window_stays',
    message: string,
    /** What the hand saw when it gave up, for the log: numbers only, never the page's address. */
    readonly seen: readonly RevealStep[] = [],
  ) {
    super(message);
  }
}

/** One look and flick of a reveal: where the element was, and what the wheel did. */
export interface RevealStep {
  /** The middle of the element, from the top of the window. */
  readonly middle: number;
  readonly viewport: number;
  readonly scrollHeight: number;
  readonly direction: 'up' | 'down';
  readonly before: number;
  readonly after: number;
}

/** What a stretch of behavior consisted of; returned with the result of the request. */
export interface BehaviorCounts {
  /** Movements of the pointer, idle ones included, and corrections after an overshoot included in one. */
  moves: number;
  /** Positions the mouse reported. */
  positions: number;
  overshoots: number;
  clicks: number;
  /** Notches of the wheel. */
  notches: number;
  /** Keys pressed, modifiers and corrections included. */
  keys: number;
  typos: number;
  /** Of the movements, the idle ones while dwelling. */
  wanders: number;
}

/** What a {@link Human} is made of. */
export interface HumanParts {
  readonly device: InputDevice;
  readonly surface: PageSurface;
  /** The persona's hand. */
  readonly profile: MotorProfile;
  /** How quickly the persona goes from one action to the next; the middle of the population when absent. */
  readonly tempo?: Tempo;
  /** The stream of this request. */
  readonly random: SeededRandom;
  readonly clock?: Clock;
  /** Waits out the rest of a dwell, and no longer than the page is there (F647); absent: by the clock, to its end. */
  readonly rest?: (ms: number) => Promise<unknown>;
  readonly cover?: Cover;
  /** Hears which keys the page was given, where the browser can say. */
  readonly ear?: KeyEar;
}

/** What may be in front of the page: a tab the page opened (F280). Nothing the hand does reaches the page then. */
export interface Cover {
  /** Whether something is in front of the page now. Asks the page nothing. */
  on(): boolean;
  /** Waits until the page has the focus again; throws when it does not get it. */
  lifted(): Promise<unknown>;
  /**
   * The stream the hand draws from for what it does because it was away:
   * the request's own stream gives the same draws whether a tab opened or
   * not.
   */
  random(): SeededRandom;
  /** How many windows began to come in front so far, also those that are gone again. */
  came?(): number;
  /** When the one after the first `nth` began to, on the hand's clock: a key sent well before reached the page. */
  cameAt?(nth: number): number | undefined;
  /**
   * Closes what lies over the page and nothing tells of, a message of the
   * browser's own: whether there was one, and it is gone (F390). It takes a
   * press of the button as it takes a key.
   */
  cleared?(): Promise<boolean>;
  /** Whether another window has the keys, also one that was there before and came to the front again. */
  elsewhere?(): Promise<boolean>;
  /** Whether a tab that nobody would tell of may have come in front again: a page that hears not all of its keys may be behind it (F531). */
  mayBe?(): boolean;
  /**
   * Whether something of the browser's own that nothing tells of may lie
   * over the page now, a question or a window: the page does not feel the
   * pointer there, and `Escape` closes it (F636, F637).
   */
  untold?(): boolean;
  /** Whether `Shift+Tab` gives the page the keys again that a `Tab` took; absent: it does. */
  readonly tabReturns?: boolean;
}

/** What came in front while keys went out. */
interface Watched {
  /** How many windows had come when the keys sent were last known to have arrived. */
  seen: number;
  /** Whether anything came since the first key: every key has to be heard then. */
  behind: boolean;
}

/** A key that went out. */
interface SentKey {
  /** Its place in the plan. */
  readonly place: number;
  /** As the page hears of it; `null` for what a letter gives with a shortcut's modifiers. */
  readonly key: string | null;
  /** Whether an accent waits for its letter once the page was given this one. */
  readonly waits: boolean;
  readonly at: number;
}

const DEAD = 'Dead';

/** A text that cannot go on. `why` names no letter: a text can be a secret. */
function unheard(why: string): BehaviorError {
  return new BehaviorError(
    'unheard',
    `something came in front of the page as the text was typed: ${why}`,
  );
}

/**
 * How long before a window began to come a key must have gone out to have
 * surely reached the page. Of 211 keys sent before one, those lost went out
 * 27 ms before it at most, on two processors that three browsers shared
 * (measured, F282).
 */
const KEY_SAFE_MS = 250;

/** How long the last keys of a text may take to be heard, and the rest between two looks. */
const KEYS_HEARD_MS = 400;
const KEYS_LOOK_MS = 25;

/** How often in a row the browser's window to choose a file in is closed before the hand gives up. */
const WINDOW_CLOSINGS = 3;

/** How long a page may take to say that it feels the pointer that came, and the rest between two looks. */
const FELT_MS = 1000;
const FELT_LOOK_MS = 50;

/** How much the hold of the key that closes something of the browser's own varies, in ms, as in {@link closeByHand}. */
const ESCAPE_HOLD_DEVIATION = 14;

/** How long a page may take to say what became of a press, and the rest between two looks whether something came in front. */
const PRESSED_MS = 1000;
const PRESSED_LOOK_MS = 20;
/** The most a page has that a press missed as it asked for another: it may stay as it is. */
const PRESSED_STAYS_MS = 5000;
/** After how long a page that said nothing is asked for a sign, and how long the release may come after that. */
const PRESSED_ASK_MS = 40;
const RELEASED_MS = 250;

/** How often the hand closes what lies over the page unseen, for one element, before it gives up. */
const UNSEEN_CLOSINGS = 2;

/** How often in a row the page has to be without the focus for another window to have it, and the rest between. */
const ELSEWHERE_LOOKS = 4;
const ELSEWHERE_REST_MS = 150;

/**
 * Why a scroll to a depth ended. `depth`: the depth was reached. `deadline`:
 * the time it was given was used up first (or, on a page without end, the
 * bound on its flicks). `page`: the page does not scroll, or not any
 * further.
 */
export type ScrollOutcome = 'depth' | 'deadline' | 'page';

/** How long the browser's smooth scrolling of one flick is given before the page is measured. */
const SCROLL_SETTLE_MS = 260;
/** Most flicks one scroll may take: a bound, not a behavior. */
const MAX_FLICKS = 400;
/** The longest the hand waits for a page to draw before it acts on it all the same. */
const PAINT_WAIT_MS = 2000;
/**
 * How often a page that may still glide from the wheel is asked where it
 * is before the hand goes to an element, and the rest before each look
 * (after the page has drawn): about three seconds at most.
 */
const REST_LOOKS = 30;
const REST_LOOK_MS = 60;
/** The rest between two looks at an element that is waited for: one that does not show yet, or that something covers. */
const LOOK_AGAIN_MS = 120;
/** How often an element is brought out from under a bar that stays in the window before the bar is waited for. */
const BAR_TURNS = 3;
/** How often a point is drawn for an element that shows in part, before the hand takes the part nearest its middle. */
const AIMS = 8;
/** Most turns of the wheel one element may take: a bound, not a behavior. */
const REVEAL_FLICKS = 60;
/** How long the hand rests at the end of a list before the wheel is for what is around it: Firefox keeps it to the list for 1.5 seconds. */
const LIST_END_MS = 1550;
/** Most windows of a list, and turns of the wheel over it, on the way to what is beyond it: one may be long, or grow as it is read. */
const LIST_WINDOWS = 6;
const LIST_TURNS = 12;
/** No time to wait: what cannot be done at once fails. */
const AT_ONCE = Number.NEGATIVE_INFINITY;
/** How many places of the page the hand has in mind when it takes the pointer off what took the wheel. */
const PLACES_ASIDE = 80;
/** How far inside the window the middle of an element has to be for the hand to go to it at once. */
export const VIEW_MARGIN = 12;

/**
 * One persona at the mouse and keyboard of its own display for the length
 * of one request (spec §10.4).
 *
 * It looks at the page through the engine (where is this element, how far
 * is the page scrolled, how much text is in view) and acts only through
 * the display's input device. Nothing here knows which browser runs.
 */
export class Human {
  readonly counts: BehaviorCounts = {
    moves: 0,
    positions: 0,
    overshoots: 0,
    clicks: 0,
    notches: 0,
    keys: 0,
    typos: 0,
    wanders: 0,
  };
  private pointer: Point | null = null;
  /** What the hand last went to, on the screen, for as long as the pointer rests there and no wheel turned. */
  private restsOn: Box | null = null;
  /** Whether this persona has moved the mouse yet, on the document that is open. */
  private touched = false;
  private notchPx = ASSUMED_NOTCH_PX;
  /** Whether the wheel turned since the page was last seen at rest. */
  private mayGlide = false;
  /**
   * What the hand did last: a key (its physical key, with or without the
   * modifiers it was pressed with; when it went down, and when it and
   * each of the modifiers that came up with it last came up), or the mouse
   * (when it was last used). The next key keeps a typist's gap to the last
   * key (F244), or the time the hand takes from the mouse to the keyboard
   * (the review of #115), and no key of it goes down before a moment after
   * it last came up (F270). `null` before any.
   */
  private lastInput:
    | {
        readonly kind: 'key';
        readonly key: string;
        readonly downAt: number;
        readonly ups: ReadonlyMap<string, number>;
      }
    | { readonly kind: 'pointer'; readonly at: number }
    | null = null;
  /**
   * When the persona came back to its page from a tab in front of it, and
   * the stream to draw its way back to the keyboard from (F280); `null`
   * once the hand used the mouse or a key since.
   */
  private away: { readonly at: number; readonly random: SeededRandom } | null = null;
  /** The stream for the browser's own window, begun with the first. */
  private besides: SeededRandom | null = null;
  /** Whether that window stayed though it was closed: nothing is pressed any more while it is there. */
  private stays = false;
  private readonly clock: Clock;

  /**
   * The stream the hand draws from now: the request's, or another one for
   * a stretch of work set aside ({@link Human.aside}).
   */
  private stream: SeededRandom;

  constructor(private readonly parts: HumanParts) {
    this.clock = parts.clock ?? systemClock;
    this.stream = parts.random;
  }

  /**
   * Does a stretch of work with the hand drawing from another stream, and
   * then from the request's again where it left off. What the hand does
   * only on some pages (answering a consent dialog, F89) draws from a
   * stream of its own, so that a page without it replays draw for draw.
   */
  async aside<T>(random: SeededRandom, work: () => Promise<T>): Promise<T> {
    const own = this.stream;
    this.stream = random;
    try {
      return await work();
    } finally {
      this.stream = own;
    }
  }

  private async position(): Promise<Point> {
    this.pointer ??= await this.parts.device.pointerPosition();
    return this.pointer;
  }

  /**
   * Waits while something the page opened is in front of it: what the hand
   * did then would go there (F280).
   *
   * @returns the stream to draw from for what comes of the wait, or `null`
   *   where it did not wait. The hand is on the mouse then.
   */
  private async uncovered(): Promise<SeededRandom | null> {
    const closed = await this.closeWindow();
    return (await this.backFromTab()) ?? closed;
  }

  /** {@link Human.uncovered}, of a tab or a window the page opened alone. */
  private async backFromTab(): Promise<SeededRandom | null> {
    const { cover } = this.parts;
    if (cover?.on() !== true) {
      return null;
    }
    const random = cover.random();
    await cover.lifted();
    this.backOnPage(random);
    return random;
  }

  /**
   * As {@link Human.backFromTab}, right before the button goes down: what
   * came over the page while the hand was on its way there is seen to too.
   */
  private async reachable(): Promise<SeededRandom | null> {
    const waited = await this.backFromTab();
    const { cover } = this.parts;
    if (waited !== null || (await cover?.cleared?.()) !== true || cover === undefined) {
      return waited;
    }
    const random = cover.random();
    this.backOnPage(random);
    return random;
  }

  /**
   * Closes the browser's own window to choose a file in, where one is open,
   * as a person does who chooses none: after a look at it, with one key.
   *
   * @returns the stream to draw from for what comes of it, or `null` where none was open.
   * @throws BehaviorError when it stays.
   */
  private async closeWindow(): Promise<SeededRandom | null> {
    const { cover, device, profile, tempo = DEFAULT_TEMPO } = this.parts;
    const window = device.inTheWay;
    if (window === undefined || !(await window.shown())) {
      return null;
    }
    const random = (this.besides ??= cover?.random() ?? this.stream);
    for (let nth = 0; nth < WINDOW_CLOSINGS && !this.stays; nth += 1) {
      await closeByHand(
        {
          drawLook: () => drawEmptyTabLook(tempo, random),
          random: () => random,
          hold: () => profile.typing.hold,
          device: () => Promise.resolve(device),
          going: () => {
            if (currentGrant()?.active === false) {
              throw new InputRevoked('the work that a window was closed for is over');
            }
          },
          inFront: () => Promise.resolve(true),
        },
        window,
      ).catch((thrown: unknown) => {
        // It went before the key did.
        if (!(thrown instanceof InputCovered)) {
          throw thrown;
        }
      });
      if (!(await window.shown())) {
        this.lastInput = null;
        this.backOnPage(random);
        return random;
      }
    }
    this.stays = true;
    throw new BehaviorError(
      'window_stays',
      "the browser's window to choose a file in is still open after the persona closed it",
    );
  }

  /** Whether something is in front of the page now, or on its way there. */
  private readonly covered = () => this.parts.cover?.on() === true;

  /** The stream for what comes of a cover that was there, though it may be gone by now. */
  private async uncoveredFor(cover: Cover): Promise<SeededRandom> {
    return (await this.uncovered()) ?? cover.random();
  }

  /**
   * Notes that the persona came back to its page just now, with the mouse:
   * a key keeps its time to that. What it draws for it comes from `random`,
   * so that the hand's own draws stay what they were (F280).
   */
  backOnPage(random: SeededRandom): void {
    this.away = { at: this.clock.now(), random };
  }

  /**
   * Notes that the page went on to another document: the hand comes to that
   * one as to any page, and moves the mouse over it before the wheel turns
   * ({@link Human.overPage}).
   */
  onNewPage(): void {
    this.touched = false;
    this.restsOn = null;
    this.mayGlide = false;
  }

  /** Notes that the hand is on the mouse now. */
  private pointerUsed(): void {
    this.lastInput = { kind: 'pointer', at: this.clock.now() };
    this.away = null;
  }

  private async play(path: PointerPath): Promise<void> {
    this.pointerUsed();
    this.restsOn = null;
    const started = this.clock.now();
    for (const sample of path.samples) {
      const wait = started + sample.t - this.clock.now();
      if (wait > 0) {
        await this.clock.sleep(wait);
      }
      await this.parts.device.pointerMove(sample.x, sample.y);
    }
    this.pointer = path.to;
    this.touched = true;
    this.pointerUsed();
    this.counts.moves += 1;
    this.counts.positions += path.samples.length;
    if (path.overshoot) {
      this.counts.overshoots += 1;
    }
  }

  /**
   * Moves the pointer to a point of the screen, aiming at something of the given size.
   *
   * @param target what it goes to, where it is to stay on that and what it rests on (F699).
   */
  private async moveToScreen(to: Point, targetSize: number, target?: Box): Promise<void> {
    const from = await this.position();
    const { restsOn: rest } = this;
    const path = planMove(
      from,
      to,
      targetSize,
      this.parts.profile,
      this.stream,
      rest === null || target === undefined ? undefined : { rest, target },
    );
    if (path.samples.length > 0) {
      await this.play(path);
    }
  }

  private static inView(box: Box, metrics: SurfaceMetrics): boolean {
    const middle = box.y + box.height / 2;
    return middle >= VIEW_MARGIN && middle <= metrics.viewport.height - VIEW_MARGIN;
  }

  /**
   * The part of an element the window shows, when that is at least half of
   * it (its middle is inside the window); `null` otherwise.
   */
  private static shownPart(box: Box, metrics: SurfaceMetrics): Box | null {
    const middle = box.y + box.height / 2;
    if (middle < 0 || middle > metrics.viewport.height) {
      return null;
    }
    const top = Math.max(0, box.y);
    const bottom = Math.min(metrics.viewport.height, box.y + box.height);
    return { ...box, y: top, height: bottom - top };
  }

  /**
   * Puts the pointer over the page: a wheel scrolls what it is over. A
   * mouse that has not moved yet is moved first even when it rests over the
   * page: a browser does not scroll for a pointer it has never seen move,
   * and neither does a person scroll without touching the mouse.
   */
  private async overPage(metrics: SurfaceMetrics): Promise<void> {
    const pointer = await this.position();
    const { origin, viewport } = metrics;
    const inside =
      pointer.x >= origin.x &&
      pointer.x < origin.x + viewport.width &&
      pointer.y >= origin.y &&
      pointer.y < origin.y + viewport.height;
    // Another place where the first is the one it rests at: that is no movement.
    for (let tries = 0; tries < 3 && !(this.touched && (inside || tries > 0)); tries += 1) {
      const random = this.stream;
      await this.moveToScreen(
        {
          x: origin.x + viewport.width * random.uniform(0.3, 0.7),
          y: origin.y + viewport.height * random.uniform(0.3, 0.7),
        },
        200,
      );
    }
  }

  /**
   * Waits until the page draws, at most {@link PAINT_WAIT_MS}. A browser
   * hands a page its pointer moves and its wheel with the frames it draws,
   * and a page that draws none for a while (a new document while a
   * software renderer compiles its shaders, on a slow machine for half a
   * second and more) loses the wheel turned meanwhile. A person, too, acts
   * on a page once it is there to see.
   */
  private async seeing(): Promise<void> {
    await this.parts.surface.painted(PAINT_WAIT_MS).catch(() => false);
  }

  /** One notch of the wheel, once nothing is in front of the page. */
  private async turn(direction: 'up' | 'down'): Promise<void> {
    for (;;) {
      await this.uncovered();
      try {
        await this.parts.device.wheelNotch(direction);
        return;
      } catch (thrown) {
        if (!(thrown instanceof InputCovered)) {
          throw thrown;
        }
      }
    }
  }

  private async flick(direction: 'up' | 'down', remaining: number): Promise<number> {
    this.pointerUsed();
    this.restsOn = null;
    const flick = planFlick(direction, remaining, this.notchPx, this.parts.profile, this.stream);
    for (const gap of flick.gaps) {
      if (gap > 0) {
        await this.clock.sleep(gap);
      }
      await this.turn(direction);
    }
    this.counts.notches += flick.gaps.length;
    this.mayGlide ||= flick.gaps.length > 0;
    this.pointerUsed();
    await this.clock.sleep(SCROLL_SETTLE_MS);
    return flick.gaps.length;
  }

  /**
   * Waits until the page rests where the wheel sent it. A browser glides
   * there over the frames it draws, and on a slow machine for longer than
   * the hand's own pause after a flick: an element found while the page
   * still glides is no longer where the pointer is sent when it gets
   * there (follow-up F66, where the hand gave up on a link and the page
   * was typed). After each time the page has drawn it is asked where it
   * is, until two looks in a row find it in the same place, at most
   * {@link REST_LOOKS} times.
   *
   * @param inside an element in a box of the page that the wheel turned: where it is, not the page.
   */
  private async resting(inside?: string): Promise<void> {
    const { surface } = this.parts;
    const read = async (): Promise<number | null> =>
      inside === undefined
        ? (await surface.metrics()).scrollY
        : ((await surface.look(inside, null))?.y ?? null);
    let last = await read().catch(() => null);
    for (let look = 0; last !== null && look < REST_LOOKS; look += 1) {
      await this.clock.sleep(REST_LOOK_MS);
      await this.seeing();
      const next = await read().catch(() => null);
      if (next === null || next === last) {
        break;
      }
      last = next;
    }
    this.mayGlide = false;
  }

  /**
   * Finds an element and scrolls with the wheel until it is in view, and
   * says where it is once the page rests.
   *
   * An element whose middle lies above the band the hand looks at, also one
   * whose top shows at the very top of the window, comes down as the wheel
   * turns up; one below it comes up as the wheel turns down. When the page
   * does not scroll any further that way, an element that shows at least
   * half of itself at the window's edge is gone to where it shows, as a
   * person points at what they see. Until F164 an element whose middle lay
   * in the top 12 pixels of the window was flicked further up, and on a page
   * at its end, which no flick down moves, the hand gave up: a persona with
   * a window 1481 pixels high, at the end of the crawl's reading room, had
   * the link to click 5 pixels from the top, three flicks moved nothing, and
   * the crawl typed the address instead (`element_not_reachable`).
   *
   * An element in a box of the page that scrolls by itself is brought into
   * that box too, with the wheel over it, once the box shows (F526). Where a
   * list in that box takes the wheel, the hand goes off it, or turns it to
   * its end where it leaves no room and is not long.
   *
   * Where something under the pointer took the wheel instead of the page, or
   * of the box the page is read in, the hand moves off it, as it does for a
   * scroll ({@link Human.offWhatTookIt}).
   *
   * @param until as {@link Human.click} has it; without it the caller looks at the element itself,
   *   and it is taken to be all of its box.
   * @throws {BehaviorError} when no element matches, or it cannot be brought into view.
   */
  private async reveal(
    selector: string,
    until?: number,
  ): Promise<{ box: Box; metrics: SurfaceMetrics; look: ElementLook | null }> {
    const { surface } = this.parts;
    const random = this.stream;
    await this.seeing();
    // A page that shows nothing yet draws its frames all the same (F421).
    await surface.heeded?.();
    const seen: RevealStep[] = [];
    // How often the wheel was turned over the page, and over a box of it that did not move.
    let [paged, stuck] = [0, 0];
    let inside = false;
    // Whether the hand went off a list in such a box since that moved last.
    let off = false;
    // How often the wheel was turned over a list that left no room beside it.
    let through = 0;
    for (let flicks = 0; flicks < REVEAL_FLICKS;) {
      if (this.mayGlide) {
        await this.resting(inside ? selector : undefined);
      }
      inside = false;
      const { box, metrics, look } = await this.place(selector, until);
      if (look?.inward != null) {
        flicks += 1;
        inside = true;
        await this.turnOver(look.inward, metrics);
        const now = await surface.look(selector, null);
        if (now?.y !== look.y) {
          [off, stuck] = [false, 0];
        } else {
          if (Human.isPageBox(look.inward, metrics) && (await this.offWhatTookIt(metrics))) {
            continue;
          }
          const inner = now.inward?.inner;
          if (inner !== undefined && inner.clear.length > 0 && !off) {
            off = true;
            await this.offTheList(inner.clear, metrics);
            continue;
          }
          // A list that leaves no room beside it is turned to its end first.
          through += 1;
          const far = (inner?.left ?? 0) > LIST_WINDOWS * metrics.viewport.height;
          if (far || through > LIST_TURNS || (until !== undefined && this.clock.now() >= until)) {
            break;
          }
          if (inner === undefined || inner.left === look.inward.inner?.left) {
            stuck += 1;
            if (stuck > 2) {
              break;
            }
            if (inner !== undefined) {
              await this.clock.sleep(random.uniform(LIST_END_MS, 1.3 * LIST_END_MS));
            }
          }
        }
        await this.clock.sleep(random.uniform(90, 260));
        continue;
      }
      if (Human.inView(box, metrics)) {
        if (look?.shown !== null) {
          return { box: look?.shown ?? box, metrics, look };
        }
        // It is there, and no turn of the wheel brings it: a closed panel, a menu beside the window.
        await this.waited(until ?? AT_ONCE, () => Human.unseen(selector, look));
        continue;
      }
      flicks += 1;
      paged += 1;
      await this.overPage(metrics);
      const middle = box.y + box.height / 2;
      const direction = middle < VIEW_MARGIN ? 'up' : 'down';
      const remaining = Math.abs(middle - metrics.viewport.height * random.uniform(0.35, 0.6));
      const before = metrics.scrollY;
      await this.flick(direction, remaining);
      const after = await surface.metrics();
      seen.push({
        middle: Math.round(middle),
        viewport: metrics.viewport.height,
        scrollHeight: metrics.scrollHeight,
        direction,
        before,
        after: after.scrollY,
      });
      if (after.scrollY === before) {
        // The page does not scroll any further this way, or not yet: once
        // it rests, an element that shows half of itself is enough.
        await this.resting();
        const now = await this.place(selector, until);
        const shown = Human.inView(now.box, now.metrics)
          ? now.box
          : Human.shownPart(now.box, now.metrics);
        if (shown !== null && now.look?.shown !== null) {
          return { ...now, box: now.look?.shown ?? shown };
        }
        if (await this.offWhatTookIt(now.metrics)) {
          continue;
        }
        if (paged > 2) {
          break;
        }
      }
      await this.clock.sleep(random.uniform(90, 260));
    }
    throw new BehaviorError(
      'element_not_reachable',
      `${selector} cannot be scrolled into view`,
      seen.slice(-4),
    );
  }

  /** Whether what a turn of the wheel is for is the box its page is read in, whose scroll bar only one of the two counts. */
  private static isPageBox({ over }: Turn, { box }: SurfaceMetrics): boolean {
    const near = (one: number, other: number) => Math.abs(one - other) < 24;
    return (
      over !== null &&
      box != null &&
      near(over.x, box.over.x) &&
      near(over.y, box.over.y) &&
      near(over.width, box.over.width) &&
      near(over.height, box.over.height)
    );
  }

  /** Where an element is, once it shows a box: until `until` it is waited for. */
  private async place(
    selector: string,
    until?: number,
  ): Promise<{ box: Box; metrics: SurfaceMetrics; look: ElementLook | null }> {
    const { surface } = this.parts;
    if (until === undefined) {
      const [box, metrics] = await Promise.all([surface.boxOf(selector), surface.metrics()]);
      if (box === null) {
        throw Human.unseen(selector, null);
      }
      return { box, metrics, look: null };
    }
    for (;;) {
      const [look, metrics] = await Promise.all([surface.look(selector, null), surface.metrics()]);
      if (look !== null && look.box !== null) {
        return { box: look.box, metrics, look };
      }
      await this.waited(until, () => Human.unseen(selector, look));
    }
  }

  /** Rests before the next look at an element, or fails with `why` once there is no time for one. */
  private async waited(until: number, why: () => BehaviorError): Promise<void> {
    const left = until - this.clock.now();
    if (left <= 0) {
      throw why();
    }
    await this.clock.sleep(Math.min(LOOK_AGAIN_MS, left));
  }

  /** Why an element has nothing to point at. */
  private static unseen(selector: string, look: ElementLook | null): BehaviorError {
    if (look === null) {
      return new BehaviorError('element_not_found', `no element matches ${selector}`);
    }
    return look.beside === null
      ? new BehaviorError('element_not_shown', `${selector} is in the page but not shown`)
      : new BehaviorError(
          'element_not_reachable',
          `${selector} lies out of sight to the ${look.beside}`,
        );
  }

  /** Moves the pointer off a list that takes the wheel, to one of the nearest places where the box around it has it. */
  private async offTheList(clear: readonly Point[], { origin }: SurfaceMetrics): Promise<void> {
    const pointer = await this.position();
    const away = ({ x, y }: Point) =>
      Math.hypot(origin.x + x - pointer.x, origin.y + y - pointer.y);
    const near = [...clear].sort((one, other) => away(one) - away(other)).slice(0, 3);
    const place = near[Math.floor(this.stream.uniform(0, near.length))] ?? near[0];
    if (place !== undefined) {
      const aside = () => this.stream.uniform(-3, 3);
      await this.moveToScreen(
        { x: origin.x + place.x + aside(), y: origin.y + place.y + aside() },
        60,
      );
    }
  }

  /** Turns the wheel over a box of the page, or over the page. */
  private async turnOver({ over, way, by, inner }: Turn, metrics: SurfaceMetrics): Promise<void> {
    const random = this.stream;
    if (over === null) {
      await this.overPage(metrics);
    } else {
      const { origin } = metrics;
      const pointer = await this.position();
      const [x, y] = [pointer.x - origin.x, pointer.y - origin.y];
      const inside =
        x > over.x && x < over.x + over.width && y > over.y && y < over.y + over.height;
      if (!inside || !this.touched) {
        await this.moveToScreen(
          {
            x: origin.x + over.x + over.width * random.uniform(0.3, 0.7),
            y: origin.y + over.y + over.height * random.uniform(0.3, 0.7),
          },
          Math.min(200, over.width, over.height),
        );
      }
    }
    const short = inner !== undefined && inner.left <= LIST_WINDOWS * metrics.viewport.height;
    const all = short && inner.clear.length === 0 ? Math.max(by, inner.left) : by;
    await this.flick(way, all * random.uniform(0.85, 1.1));
  }

  /**
   * Waits until an element shows something and takes a press, for a step
   * that is not to begin before; does nothing with the hand.
   */
  async shows(selector: string, until: number): Promise<void> {
    for (;;) {
      const { look } = await this.place(selector, until);
      if (look?.disabled !== true && look?.unpressed !== true) {
        return;
      }
      await this.waited(until, () => Human.unpressable(selector, look));
    }
  }

  /** Why a control is not pressed that a person sees to be grey (F545), or a link or a button that no press reaches. */
  private static unpressable(selector: string, { disabled }: ElementLook): BehaviorError {
    return new BehaviorError(
      'element_disabled',
      disabled
        ? `${selector} is disabled`
        : `${selector} takes no press: a press there goes to what lies behind it (pointer-events: none)`,
    );
  }

  /**
   * Moves the pointer onto an element and rests there as a person does before acting.
   *
   * @param until as {@link Human.click} has it. Without it the caller looks
   *   at what the pointer rests on itself, and the element only has to be there.
   * @param to what the hand goes there for.
   */
  async hover(selector: string, until?: number, to: Purpose = 'point'): Promise<void> {
    // Nobody points at a page a tab is in front of (F280).
    await this.uncovered();
    if (until !== undefined) {
      await this.reach(selector, until, to);
      return;
    }
    const { box, metrics } = await this.reveal(selector);
    await this.pointAt(planClickPoint(box, this.stream), box, metrics);
  }

  /**
   * Moves the pointer to a point of the window, on something of the given size, and rests there.
   *
   * @param menu as {@link ElementLook.menu} has it: the hand goes along what opened it first.
   */
  private async pointAt(
    point: Point,
    on: Box,
    { origin }: SurfaceMetrics,
    menu?: ElementLook['menu'],
  ): Promise<void> {
    const onScreen = (box: Box): Box => ({ ...box, x: origin.x + box.x, y: origin.y + box.y });
    const target = onScreen(on);
    if (menu !== undefined && this.restsOn !== null) {
      const { box, level } = menu;
      const turn = onScreen({ ...level, x: on.x, width: on.width });
      await this.moveToScreen(
        planClickPoint(turn, this.stream),
        Math.min(turn.width, turn.height),
        onScreen(level),
      );
      const [shortest, longest] = this.parts.profile.overshoot.pause;
      await this.clock.sleep(this.stream.uniform(shortest, longest));
      this.restsOn = onScreen(box);
    }
    await this.moveToScreen(
      { x: origin.x + point.x, y: origin.y + point.y },
      Math.min(on.width, on.height),
      target,
    );
    this.restsOn = target;
    const { hover } = this.parts.profile;
    await this.clock.sleep(Math.min(1500, this.stream.logNormal(hover.median, hover.sigma)));
  }

  /**
   * Moves the pointer onto what a person sees of an element, until a press
   * there is for it (F526). One that moved while the hand was on its way is
   * followed. One that something lies over is brought out from under it
   * where the wheel does that, and waited for otherwise: once the pointer
   * is there, as many a page shows a button only then. A hand that only
   * points at it is there also where its own card draws over it (F669).
   *
   * Where the page does not feel the pointer come, something of the
   * browser's own lies over it, which no page can tell of, and which would
   * take the press: it is closed first ({@link Human.closeUnseen}).
   *
   * @param unfelt how often the hand came to the element so far and the page did not feel it.
   */
  private async reach(selector: string, until: number, to: Purpose, unfelt = 0): Promise<void> {
    let turned = 0;
    for (let there = false; ;) {
      const { box, metrics, look } = await this.reveal(selector, until);
      const takes = look?.takes ?? [];
      const free = takes.includes(true);
      if (!free && look?.outward != null && turned < BAR_TURNS) {
        turned += 1;
        await this.turnOver(look.outward, metrics);
        await this.clock.sleep(this.stream.uniform(90, 260));
        continue;
      }
      let last = look;
      if (free || !there) {
        there = true;
        const part = to === 'type' ? (look?.first ?? null) : null;
        const point = part === null ? this.aimAt(box, takes) : planClickPoint(part, this.stream);
        await this.pointAt(point, part ?? box, metrics, look?.menu);
        last = await this.feeling(selector, to);
      } else if (to === 'point') {
        // What the card draws over it may still have been on its way.
        last = await this.feeling(selector, to);
      }
      if (last !== null && cameTo(last, to)) {
        if (last.felt || (await this.elsewhere())) {
          return;
        }
        const { keys } = last;
        return this.aside(this.parts.cover?.random() ?? this.stream, async () => {
          const next = await this.closeUnseen(selector, until, keys, unfelt);
          await this.reach(selector, until, to, next);
        });
      }
      await this.waited(until, () => {
        if (last?.shown == null || (!last.visible && !last.takes.includes(true))) {
          return Human.unseen(selector, last);
        }
        return last.cover === null
          ? Human.astray(selector)
          : new BehaviorError('element_covered', `${selector} is covered by <${last.cover}>`);
      });
    }
  }

  /**
   * The element under the pointer that came to it, once the page feels it:
   * a page hears of a move with the next frame it draws. Where nothing
   * unseen can lie over the page, it is taken to feel it.
   */
  private async feeling(selector: string, to: Purpose): Promise<ElementLook | null> {
    const { cover } = this.parts;
    const by = this.clock.now() + FELT_MS;
    for (;;) {
      const look = await this.under(selector);
      if (look === null || !cameTo(look, to) || look.felt) {
        return look;
      }
      if (cover?.untold?.() !== true) {
        return { ...look, felt: true };
      }
      if (this.clock.now() >= by) {
        return look;
      }
      await this.clock.sleep(FELT_LOOK_MS);
    }
  }

  /** Whether another tab or window is in front of the page, or has the keys. */
  private async elsewhere(): Promise<boolean> {
    return this.covered() || (await this.parts.cover?.elsewhere?.()) === true;
  }

  /**
   * Closes what lies over the page and nothing tells of: a question of the
   * browser's own, as whether a site may send messages (F636), or a window,
   * as the one for a passkey (F637). A person looks at it, and closes it
   * with `Escape`. The first time the hand only looks and goes to the
   * element again, as a move can be lost: the key is not for the page.
   *
   * @param keys how many keys the page was given before, as {@link ElementLook.keys} has it.
   * @param unfelt how often the page did not feel the hand before this time.
   * @returns how often that is now. Where the page itself was given the
   *   key, or a frame in it may have been, what lies there does not go by
   *   it, and no other is pressed.
   */
  private async closeUnseen(
    selector: string,
    until: number,
    keys: number | null,
    unfelt: number,
  ): Promise<number> {
    const { device, profile, tempo = DEFAULT_TEMPO } = this.parts;
    const late = until !== AT_ONCE && this.clock.now() >= until;
    if (late || unfelt > UNSEEN_CLOSINGS) {
      throw new BehaviorError(
        'browser_over',
        `a window or a question of the browser's own lies over ${selector}`,
      );
    }
    if (unfelt === 0) {
      await this.clock.sleep(drawEmptyTabLook(tempo, this.stream));
      return 1;
    }
    try {
      await device.keyDown('Escape', this.covered);
    } catch (thrown) {
      // Something else came in front as the key went down.
      if (!(thrown instanceof InputCovered)) {
        throw thrown;
      }
      await this.uncovered();
      return unfelt;
    }
    await this.clock.sleep(
      Math.max(35, this.stream.normal(profile.typing.hold, ESCAPE_HOLD_DEVIATION)),
    );
    await device.keyUp('Escape');
    await device.flush();
    this.lastInput = null;
    this.backOnPage(this.stream);
    const now = await this.under(selector);
    const heard = now !== null && (keys === null || now.keys === null || now.keys > keys);
    return heard ? UNSEEN_CLOSINGS + 1 : unfelt + 1;
  }

  /** Where on what shows of an element the hand goes: to a part that takes a press, where any does. */
  private aimAt(shown: Box, takes: readonly boolean[]): Point {
    const point = planClickPoint(shown, this.stream);
    const nearest = PARTS_FROM_MIDDLE.find((part) => takes[part] === true);
    if (nearest === undefined || takes[partOf(shown, point)] === true) {
      return point;
    }
    for (let drawn = 0; drawn < AIMS; drawn += 1) {
      const other = planClickPoint(shown, this.stream);
      if (takes[partOf(shown, other)] === true) {
        return other;
      }
    }
    return planClickPoint(boxOfPart(shown, nearest), this.stream);
  }

  private static astray(selector: string): BehaviorError {
    return new BehaviorError('element_not_reachable', `${selector} did not stay where it was`);
  }

  /**
   * Whether the element slid away under the button that just came up. A page
   * that does not say so in time, or that has something in front of it by
   * now, was pressed.
   *
   * @param heard what the page says of the press, asked before the button went down.
   * @param busyMs how long a page that is only busy has for that, {@link PRESSED_MS} at least.
   */
  private async slidAway(heard: Promise<boolean | null>, busyMs: number): Promise<boolean> {
    const { surface } = this.parts;
    const up = this.clock.now();
    let slid = await this.saidBy(heard, () => up + PRESSED_ASK_MS);
    if (slid === undefined) {
      let late = Number.POSITIVE_INFINITY;
      surface.press('heard').then(
        () => {
          late = this.clock.now() + RELEASED_MS;
        },
        () => undefined,
      );
      const busy = up + Math.max(PRESSED_MS, busyMs);
      const by = () => (surface.goesOn?.() === true ? up + PRESSED_MS : busy);
      slid = await this.saidBy(heard, () => Math.min(by(), late));
    }
    if (slid === undefined) {
      this.endPress();
    }
    return slid === true;
  }

  /** What was asked of the page; `undefined` where it is not said by then, or something came in front. */
  private async saidBy<T>(asked: Promise<T>, by: () => number): Promise<T | null | undefined> {
    let said: { readonly is: T | null } | undefined;
    const answer = asked.then(
      (is) => {
        said = { is };
      },
      () => {
        said = { is: null };
      },
    );
    const answered = () => said;
    while (answered() === undefined && !this.covered() && this.clock.now() < by()) {
      await Promise.race([answer, this.clock.sleep(PRESSED_LOOK_MS)]);
    }
    return answered()?.is;
  }

  /**
   * Whether the page that was pressed went on to another by itself, or is on
   * its way there: it is not pressed again. An element that is gone from a
   * page that stays, and a page that is only busy, are no such thing. One
   * that asked for another may stay as well, where the answer is no page
   * (F739): that is waited for a while, as nothing was clicked yet.
   *
   * @param until as {@link Human.click} has it.
   */
  private async wentOn(until: number): Promise<boolean> {
    const { surface } = this.parts;
    const leaves = () => surface.goesOn?.() === true;
    // The page that comes at last, or the one that stays, has the same time to say so.
    let by = this.clock.now() + PRESSED_MS;
    const most = Math.min(until, this.clock.now() + PRESSED_STAYS_MS);
    const here = await this.saidBy(surface.press('here'), () => {
      const now = this.clock.now();
      if (leaves() && now < most) {
        by = now + PRESSED_MS;
      }
      return by;
    });
    return here === false || (here === undefined && leaves());
  }

  /** Has the page listen for no press any more: what it was asked of one is over. */
  private endPress(): void {
    this.parts.surface.press('end').catch(() => undefined);
  }

  /** The element as it is now, and whether a press where the pointer rests is for it. */
  private async under(selector: string): Promise<ElementLook | null> {
    const { surface } = this.parts;
    const [{ x, y }, { origin }] = await Promise.all([this.position(), surface.metrics()]);
    return surface.look(selector, { x: x - origin.x, y: y - origin.y });
  }

  /**
   * Clicks an element: the pointer travels there, rests, the button goes down and up.
   * An element that slides away while the button is down was not clicked:
   * the hand goes to it again (F700).
   *
   * @param until until when, on the hand's clock, an element is waited for
   *   that does not show yet or that something lies over; without it, it has to show at once.
   * @param first whether the hand is to type there: it clicks {@link ElementLook.first} where there is one (F529, F544).
   * @param busyMs how long a page that is only busy has to say whether the press missed; what follows waits for it.
   * @returns how long, in ms, it waited for a page that was busy, past the
   *   {@link PRESSED_MS} a page has anyhow: who watches what the click led to
   *   has watched for so long already (F739).
   * @throws {BehaviorError} when a press would not have been for the element, or it slid away under every one.
   */
  async click(
    selector: string,
    until = AT_ONCE,
    first = false,
    busyMs = PRESSED_MS,
  ): Promise<number> {
    for (;;) {
      await this.shows(selector, until);
      const began = this.clock.now();
      await this.hover(selector, until, first ? 'type' : 'press');
      let heard = Promise.resolve<boolean | null>(null);
      try {
        const pressed = await this.pressButton(
          async () => {
            const look = await this.under(selector);
            return look?.on === true && !look.disabled && look.unpressed !== true;
          },
          () => {
            heard = this.parts.surface.press('hear');
            heard.catch(() => undefined);
          },
        );
        if (!pressed) {
          continue;
        }
      } catch (thrown) {
        this.endPress();
        // Something came in front as the button went down: the hand goes to it again.
        if (!(thrown instanceof InputCovered)) {
          throw thrown;
        }
        continue;
      }
      const up = this.clock.now();
      if (!(await this.slidAway(heard, Math.min(busyMs, until - up)))) {
        return Math.max(0, this.clock.now() - up - PRESSED_MS);
      }
      // Another try takes about as long as this one: one without the time for it says why instead.
      const now = this.clock.now();
      const left = until - (now - began) - now;
      await this.clock.sleep(Math.min(LOOK_AGAIN_MS, Math.max(0, left)));
      if (await this.wentOn(until)) {
        return 0;
      }
      if (left <= 0) {
        throw Human.astray(selector);
      }
    }
  }

  /**
   * Presses the left button where the pointer rests and lets it go: the
   * second half of a click, for a caller that looks at what the pointer
   * rests on (after {@link Human.hover}) before it clicks.
   *
   * @param still looked at again where the hand waited for its page, right
   *   before it presses: what the pointer rests on may be another thing by then.
   * @param before called right before the button goes down.
   * @returns whether it pressed: not where `still` says no.
   * @throws InputCovered when the browser's own window is open: nothing was
   *   pressed, and the next hover closes it.
   */
  async pressButton(still?: () => Promise<boolean>, before?: () => void): Promise<boolean> {
    const { buttonHold, hover } = this.parts.profile;
    let away = await this.reachable();
    const waited = away !== null;
    while (away !== null) {
      // Nobody presses in the moment their page is back.
      await this.clock.sleep(Math.min(1500, away.logNormal(hover.median, hover.sigma)));
      away = await this.reachable();
    }
    if (waited && still !== undefined && !(await still())) {
      return false;
    }
    this.pointerUsed();
    before?.();
    await this.parts.device.buttonDown('left');
    await this.clock.sleep(Math.max(35, this.stream.normal(buttonHold.mean, buttonHold.deviation)));
    await this.parts.device.buttonUp('left');
    await this.parts.device.flush();
    this.pointerUsed();
    this.counts.clicks += 1;
    return true;
  }

  /**
   * Scrolls to a depth of the document with the wheel, down or up to it, a
   * flick at a time, resting after each for as long as the text that came
   * into view takes this persona to skim, and now and then scrolling back a
   * little. Where the document stands still and the page scrolls in a box,
   * that box is scrolled (F530).
   *
   * A flick that moves nothing may have gone to something else under the
   * pointer (a list, a map): the pointer goes off it before the next.
   *
   * @param depth where to end, as a share of the scrollable height.
   * @param deadline a time of the clock after which no further flick starts
   *   and no rest goes on: the scrolling ends at most one flick after it.
   * @param between asked before every turn of the wheel; true when it did
   *   something on the page (answered a consent dialog, F89), or came to
   *   another document ({@link Human.onNewPage}), after which the page is
   *   looked at again before the next turn. It draws nothing from the
   *   request's stream when it does nothing.
   * @param how `upToo` (as unsaid): whether it goes up to a depth above where the page is; a
   *   reader who only means to read on is there already. `comes`: whether a hand that has not
   *   moved over the document yet takes its time to ({@link Human.arrives}), as on a visit.
   * @returns why the scrolling ended. A depth that was reached with the
   *   last flick before the deadline counts as reached.
   */
  async scrollTo(
    depth: number,
    deadline = Number.POSITIVE_INFINITY,
    between?: () => Promise<boolean>,
    { upToo = true, comes = false }: { readonly upToo?: boolean; readonly comes?: boolean } = {},
  ): Promise<ScrollOutcome> {
    const { surface, profile } = this.parts;
    const random = this.stream;
    const seeing = () => (comes && !this.touched ? this.arrives(deadline) : this.seeing());
    await seeing();
    let metrics = await surface.metrics();
    if (metrics.box == null) {
      await this.overPage(metrics);
    }
    let stuck = false;
    // Which way it goes is settled once: a flick that went past the depth is not taken back.
    let way: 'up' | 'down' | null = null;
    for (let count = 0; count < MAX_FLICKS; count += 1) {
      const { at, end: scrollable } = Human.scrolled(metrics);
      const target = scrollable * depth;
      way ??= upToo && target < at ? 'up' : 'down';
      const remaining = way === 'down' ? target - at : at - target;
      // The top of a page is where the wheel turns no further, not a little below it.
      if (remaining < (way === 'up' && target === 0 ? 1 : Math.max(8, this.notchPx / 3))) {
        // A document that ends inside its window has no depth to reach.
        return scrollable === 0 ? 'page' : 'depth';
      }
      if (this.clock.now() >= deadline) {
        return 'deadline';
      }
      if (between !== undefined && (await between())) {
        // Something was done on the page between two turns of the wheel:
        // it is looked at again before the next. Another document is come
        // to as the first one was, above.
        const another = !this.touched;
        if (another) {
          stuck = false;
          await seeing();
        }
        metrics = await surface.metrics();
        if (another && metrics.box == null) {
          await this.overPage(metrics);
        }
        continue;
      }
      const turned = this.counts.notches;
      if (metrics.box == null) {
        await this.flick(way, remaining);
      } else {
        await this.turnOver({ over: metrics.box.over, way, by: remaining }, metrics);
      }
      const notches = this.counts.notches - turned;
      metrics = await surface.metrics();
      const now = Human.scrolled(metrics).at;
      const moved = way === 'down' ? now - at : at - now;
      if (moved <= 0) {
        // The page does not scroll any further (or at all), or it drew
        // nothing while the wheel turned, or something under the pointer
        // took the wheel: once it draws, with the pointer off that, one
        // more flick tells them apart.
        const again = stuck;
        stuck = true;
        if (!again) {
          await this.seeing();
          metrics = await surface.metrics();
        }
        if (!(await this.offWhatTookIt(metrics)) && again) {
          return 'page';
        }
        continue;
      }
      stuck = false;
      this.notchPx = Math.max(20, moved / notches);
      // A rest never outlasts the time the scrolling was given: whoever set
      // the deadline has something to do after it. (The draws are the same
      // either way, so a page replays.)
      const left = () => Math.max(0, deadline - this.clock.now());
      const rest = readingPause(await surface.visibleWords(), profile, random);
      await this.clock.sleep(Math.min(rest, left()));
      if (scrollsBack(profile, random) && this.clock.now() < deadline) {
        await this.flick(way === 'down' ? 'up' : 'down', this.notchPx * random.uniform(0.5, 2));
        const settle = random.uniform(350, 1100);
        await this.clock.sleep(Math.min(settle, left()));
        metrics = await surface.metrics();
      }
    }
    // The bound on the flicks: a page that grows as fast as it is scrolled.
    return 'deadline';
  }

  /** How far the page is scrolled, or the box it is read in, and how far it can be. */
  private static scrolled({ box, scrollY, scrollHeight, viewport }: SurfaceMetrics): {
    at: number;
    end: number;
  } {
    return box ?? { at: scrollY, end: Math.max(0, scrollHeight - viewport.height) };
  }

  /**
   * Takes the pointer off what takes the wheel for itself, to a place near
   * by where the wheel scrolls the page.
   *
   * @returns whether it moved: not where the wheel scrolls the page already, or does so nowhere.
   */
  private async offWhatTookIt(metrics: SurfaceMetrics): Promise<boolean> {
    const { surface } = this.parts;
    const { origin, viewport } = metrics;
    const pointer = await this.position();
    const from = { x: pointer.x - origin.x, y: pointer.y - origin.y };
    const [reaches] = (await surface.wheelReaches?.([from])) ?? [];
    if (reaches !== false) {
      return false;
    }
    const random = this.stream;
    const on = metrics.box?.over ?? { x: 0, y: 0, ...viewport };
    const places = Array.from({ length: PLACES_ASIDE }, () => ({
      x: on.x + on.width * random.uniform(0.02, 0.97),
      y: on.y + on.height * random.uniform(0.05, 0.95),
    }));
    const free = (await surface.wheelReaches?.(places)) ?? [];
    const away = ({ x, y }: Point) => Math.hypot(x - from.x, y - from.y);
    const [place] = places
      .filter((_, nth) => free[nth] === true)
      .sort((one, other) => away(one) - away(other));
    if (place === undefined) {
      return false;
    }
    await this.moveToScreen({ x: origin.x + place.x, y: origin.y + place.y }, 60);
    return true;
  }

  /**
   * Types text on the keyboard, key by key. The caller has put the focus
   * where it belongs.
   *
   * With `signal`, typing stops at the next key once it is aborted (a step
   * whose budget ran out): no key goes down after that, every key still
   * down comes up, and the keys lent for the text are given back. Nothing
   * of the text then lands anywhere later (the next step, the next
   * request's tab).
   *
   * Where something came in front of the page meanwhile, the page is asked
   * which keys it was given, and the text goes on from the first one it was
   * not (F282).
   *
   * A `Tab` past the page's last field takes the focus out of the page: the
   * hand types no more of the text then, and goes back to the page.
   *
   * @throws {BehaviorError} `stopped` when the signal stopped it before its last key; `tab_left`
   *   when a `Tab` of the text left the page; `unheard` when keys may have been lost and nobody can
   *   tell which, or the page would be left with a wrong text.
   */
  async type(
    text: string,
    options: { readonly typos: boolean; readonly signal?: AbortSignal },
  ): Promise<void> {
    try {
      await this.typeKeys(text, options);
    } catch (thrown) {
      if (thrown instanceof BehaviorError && thrown.reason === 'tab_left') {
        // Every key is up by now, and the keys lent for the text are given back.
        await this.backByTab();
      }
      throw thrown;
    }
  }

  /** {@link Human.type}, up to the `Tab` that left the page. */
  private async typeKeys(
    text: string,
    options: { readonly typos: boolean; readonly signal?: AbortSignal },
  ): Promise<void> {
    const { device, profile } = this.parts;
    const random = this.stream;
    const { signal } = options;
    // A typing stopped before it began touches nothing: not the keys, not
    // the keymap that another typing may be using now. (Read through a
    // function: the signal is aborted from outside, at any await.)
    const stopped = () => signal?.aborted === true;
    if (stopped()) {
      throw new BehaviorError('stopped', 'typing was stopped before its first key');
    }
    // Keys pressed and not yet released, in the order they went down.
    const down: string[] = [];
    let lending: Lending | null = null;
    // The last key of the text that went down (not a modifier), and when
    // it went down and up: what the next key keeps its gap to.
    let last: { key: string; downAt: number; upAt: number } | null = null;
    // When `Shift` and `AltGraph` last came up: the next key that needs
    // one waits for it too (F270).
    const modifierUps = new Map<string, number>();
    // When each of the text's keys last came up, by its physical key: a
    // key after the text that shares one waits for its release (the
    // review of F270: only the last key's was kept).
    const keyUps = new Map<string, number>();
    // A dead key waits for its letter: a stop between the two would leave
    // the browser composing, so the letter still comes, on its own time.
    let composing = false;
    // When a `Tab` went down that nobody has looked after yet.
    let tabbed: number | null = null;
    let hearing: Hearing | undefined;
    try {
      // Keys the layout lacks are lent before the plan's clock starts, so
      // that the keyboard's change takes no time out of a hold or a gap
      // (browser-07). A lending that fails half way gives back its own.
      lending = await device.prepare(text);
      const plan = planTyping(text, (key) => device.levelsOf(key), profile, random, options);
      // The first key keeps its gap to what the hand did last, drawn after
      // the plan: the plan of a text is the same whatever came before.
      // The text's first key, and the modifiers that go down before it.
      const firstKeys: string[] = [];
      for (const action of plan.actions) {
        if (action.action !== 'down') {
          continue;
        }
        firstKeys.push(action.key);
        if (action.key !== 'Shift' && action.key !== 'AltGraph') {
          break;
        }
      }
      const { cover, ear } = this.parts;
      const watched: Watched = { seen: this.came(), behind: false };
      // Also where the page is back already, before the hand looked: keys may be lost all the same.
      const interrupted = () => this.interrupted(watched);
      hearing = await ear?.begin();
      const firstKey = firstKeys.at(-1);
      if (firstKey !== undefined) {
        await this.beforeKey(this.physicalOf(firstKey), firstKeys.slice(0, -1), signal);
      }
      this.lastInput = null;
      let sent: SentKey[] = [];
      // Whether the field took the wrong key that went out last.
      let slipped: (() => Promise<boolean>) | undefined;
      // The modifiers the next key is typed with, which came up for a cover.
      let lifted: string[] = [];
      let started = this.clock.now();
      /** The place of the first key the page was not given, for the plan to go on from. */
      const again = (heard: number): number => {
        const from = sent[heard]?.place ?? 0;
        sent = sent.slice(0, heard);
        composing = false;
        lifted = heldBefore(plan.actions, from);
        started = this.clock.now() - (plan.actions[from]?.t ?? 0);
        return from;
      };
      /** Lets a key of the text up, where it is still down. */
      const release = async (key: string) => {
        if (!down.includes(key)) {
          return;
        }
        await device.keyUp(key);
        if (last !== null && last.key === key) {
          last.upAt = this.clock.now();
        }
        if (key === 'Shift' || key === 'AltGraph') {
          modifierUps.set(key, this.clock.now());
        } else {
          keyUps.set(this.physicalOf(key), this.clock.now());
        }
        const at = down.lastIndexOf(key);
        if (at >= 0) {
          down.splice(at, 1);
        }
      };
      /**
       * Waits for what the page says before the plan goes on from `place`.
       * The fingers do not wait with it: a letter that is still down comes up
       * in its time, or the keyboard would repeat it on a page that is busy (F664).
       */
      const meanwhile = async <T>(place: number, asked: Promise<T>): Promise<T> => {
        let told = false as boolean;
        const over = () => {
          told = true;
        };
        asked.then(over, over);
        for (const { action, key, t } of plan.actions.slice(place)) {
          const letter = key !== 'Shift' && key !== 'AltGraph';
          if (action === 'down' || !letter || !down.includes(key)) {
            continue;
          }
          const left = Math.max(0, started + t - this.clock.now());
          await Promise.race([asked, this.clock.sleep(left)]);
          if (told) {
            break;
          }
          await release(key);
        }
        return asked;
      };
      /** Sees that the page still has the keys after a `Tab`, before the next one goes out. */
      const stillThere = async () => {
        if (tabbed === null || cover?.elsewhere === undefined) {
          return;
        }
        const from = this.clock.now();
        const at = tabbed;
        tabbed = null;
        await this.clock.sleep(Math.max(0, at + TAB_LOOK_AFTER_MS - from));
        // Not held while it is looked: the keyboard would repeat it.
        await release('Tab');
        if (await this.tabLeft(at, interrupted)) {
          throw new BehaviorError('tab_left', TAB_LEFT);
        }
        started += this.clock.now() - from;
      };
      for (let place = 0; ; place += 1) {
        const action = plan.actions[place];
        if (action === undefined) {
          await device.flush();
          await stillThere();
          const lost = await this.lostAtEnd(hearing, sent, watched, true);
          if (lost === null) {
            break;
          }
          this.away = null;
          await this.pause(drawHandTravel(profile, cover?.random() ?? random), signal);
          if (stopped()) {
            throw new BehaviorError('stopped', 'typing was stopped before its last key');
          }
          place = again(lost) - 1;
          continue;
        }
        const wait = started + action.t - this.clock.now();
        if (wait > 0) {
          await this.pause(wait, composing ? undefined : signal);
        }
        if (stopped() && !composing) {
          throw new BehaviorError('stopped', 'typing was stopped before its last key');
        }
        if (action.action === 'down') {
          await stillThere();
          if (action.slip === true) {
            const from = this.clock.now();
            slipped = await meanwhile(place, Promise.resolve(hearing?.slip?.()));
            started += this.clock.now() - from;
          } else if (action.key === 'Backspace' && slipped !== undefined) {
            const took = await slipped();
            slipped = undefined;
            if (!took) {
              // Nothing came of the wrong key: there is nothing to take back (F532).
              continue;
            }
          }
          const press = async (key: string) => {
            // The plan keeps `Shift` and `AltGraph` up a moment before they go
            // down again; a release the machine sent late keeps it too.
            const up = modifierUps.get(key);
            if (up !== undefined && this.clock.now() < up + REPRESS_MS[0]) {
              await this.clock.sleep(up + REPRESS_MS[0] - this.clock.now());
            }
            // The letter of a dead key goes out whatever is in front, where
            // nobody could tell afterwards that the page has the accent alone.
            await device.keyDown(key, composing && ear === undefined ? undefined : interrupted);
            down.push(key);
            this.counts.keys += 1;
            const modifier = key === 'Shift' || key === 'AltGraph';
            const accent = key.startsWith('Dead:');
            sent.push({
              place,
              // Firefox tells the page the letter alone after an accent, not the two as one.
              key: accent ? DEAD : key,
              waits: accent || (composing && modifier),
              at: this.clock.now(),
            });
          };
          let lost: number | null = null;
          for (;;) {
            try {
              if (cover !== undefined && (!composing || ear !== undefined) && interrupted()) {
                throw new InputCovered('the page is behind another');
              }
              for (const modifier of [...lifted]) {
                const from = this.clock.now();
                await press(modifier);
                lifted = lifted.filter((key) => key !== modifier);
                await this.pause(cover?.random().uniform(35, 95) ?? 0, signal);
                started += this.clock.now() - from;
              }
              if (stopped() && !composing) {
                throw new BehaviorError('stopped', 'typing was stopped before its last key');
              }
              await press(action.key);
              break;
            } catch (thrown) {
              if (!(thrown instanceof InputCovered) || cover === undefined) {
                throw thrown;
              }
              // A tab or a window is in front, or on its way there (F280, F282): no
              // key stays down meanwhile, where it would repeat or come up elsewhere.
              const came = this.clock.now();
              const since = cover.cameAt?.(watched.seen);
              for (const key of [...down].reverse()) {
                await device.keyUp(key);
                down.splice(down.lastIndexOf(key), 1);
                if (key === 'Shift' || key === 'AltGraph') {
                  modifierUps.set(key, this.clock.now());
                  lifted.unshift(key);
                }
              }
              // The page may be back already, while the keys went up: then
              // the cover's stream is the one to draw from all the same.
              const away = await this.uncoveredFor(cover);
              watched.seen = this.came();
              watched.behind ||= sent.length > 0;
              this.away = null;
              await this.pause(drawHandTravel(profile, away), signal);
              if (stopped()) {
                throw new BehaviorError('stopped', 'typing was stopped before its last key');
              }
              if (sent.length === 0 && hearing !== undefined) {
                const said = await hearing.heard([]);
                // Anew: it may have begun to hear with the focus elsewhere.
                hearing.end();
                hearing = await ear?.begin();
                const moved = said.is === 'heard' && said.moved;
                // Behind a dialog of the browser's own the page has no focus at all.
                if (moved && (await hearing?.heard([]))?.is === 'heard') {
                  throw unheard('the page put its focus elsewhere before the text was whole');
                }
              }
              lost = await this.lostOf(hearing, sent, since, 'typing on');
              if (lost !== null) {
                break;
              }
              started += this.clock.now() - came;
            }
          }
          if (lost !== null) {
            place = again(lost) - 1;
            continue;
          }
          if (action.key !== 'Shift' && action.key !== 'AltGraph') {
            composing = action.key.startsWith('Dead:');
            const now = this.clock.now();
            last = { key: action.key, downAt: now, upAt: now };
            tabbed = action.key === 'Tab' ? now : tabbed;
          }
        } else {
          await release(action.key);
        }
      }
      this.counts.typos += plan.typos;
      if (last !== null) {
        const key = this.physicalOf(last.key);
        this.lastInput = {
          kind: 'key',
          key,
          downAt: last.downAt,
          ups: new Map([...modifierUps, ...keyUps, [key, last.upAt]]),
        };
      }
    } finally {
      hearing?.end();
      // What is still down comes up, the last pressed first, while the
      // keys lent to it are still lent. Each release is tried: one the
      // display refuses does not keep the others down.
      for (const key of down.reverse()) {
        await device.keyUp(key).catch(() => undefined);
      }
      // Only what this typing lent goes back; another's keys stay.
      if (lending !== null) {
        await device.unprepare(lending);
      }
    }
  }

  /**
   * Whether the `Tab` that went down at `at` took the focus out of the page.
   *
   * @param interrupted whether something came in front of the page: that is seen to elsewhere.
   */
  private async tabLeft(at: number, interrupted: () => boolean): Promise<boolean> {
    const { cover } = this.parts;
    if (cover?.elsewhere === undefined) {
      return false;
    }
    await this.clock.sleep(Math.max(0, at + TAB_LOOK_AFTER_MS - this.clock.now()));
    return leftByTab(
      async () => (await cover.elsewhere?.()) === true,
      interrupted,
      (ms) => this.clock.sleep(ms),
    );
  }

  /**
   * Goes back to the page a `Tab` left, as a person does who went one field
   * too far: with the same key the other way. The step has failed by then,
   * so what comes of it fails nothing more. Not where the browser does not
   * give the page its keys back for it ({@link Cover.tabReturns}).
   *
   * @param forwards whether the page was left before its first field, by `Shift+Tab`.
   */
  async backByTab(forwards = false): Promise<void> {
    if (this.parts.cover?.tabReturns === false) {
      return;
    }
    const listen = () => Promise.resolve();
    await this.pressChord(forwards ? [] : ['Shift'], 'Tab', this.stream, [], listen).catch(
      () => undefined,
    );
  }

  /** How many windows began to come in front so far. */
  private came(): number {
    return this.parts.cover?.came?.() ?? 0;
  }

  /** Whether something is in front of the page, or was since, where a page can say what it was given. */
  private interrupted(watched: Watched): boolean {
    return this.covered() || (this.parts.ear !== undefined && this.came() !== watched.seen);
  }

  /** What the page heard of the keys sent by now, where something in front began to come at `since`. */
  private ask(hearing: Hearing, sent: readonly SentKey[], since: number): Promise<HeardKeys> {
    const late = sent.findIndex((key) => key.at >= since - KEY_SAFE_MS);
    return hearing.heard(
      sent.map((key) => key.key),
      late < 0 ? sent.length : late,
    );
  }

  /**
   * What the page heard of the keys sent, once it heard them all or had
   * {@link KEYS_HEARD_MS} for it; `null` where nothing hears them.
   *
   * @param since when what is in front began to come; the keys sent well before it are sure.
   * @param enough ends the wait early.
   */
  private async heardOf(
    hearing: Hearing | undefined,
    sent: readonly SentKey[],
    since: () => number,
    enough: () => boolean = () => false,
  ): Promise<HeardKeys | null> {
    if (hearing === undefined) {
      return null;
    }
    const until = this.clock.now() + KEYS_HEARD_MS;
    for (;;) {
      const heard = await this.ask(hearing, sent, since());
      const waits =
        heard.is === 'unknown' ||
        (heard.is === 'heard' && (heard.count < sent.length || heard.doubt === true));
      if (!waits || enough() || this.clock.now() >= until) {
        return heard;
      }
      await this.clock.sleep(KEYS_LOOK_MS);
    }
  }

  /**
   * How many of the keys sent the page was given, once it is back from
   * behind something; `null` where it was given all.
   *
   * @param since when what was in front began to come there; absent where nobody knows.
   * @param then whether the hand types on after these keys, they end a text, or are no text.
   * @throws {BehaviorError} `unheard` when nobody can tell, or typing on would make a wrong text.
   */
  private async lostOf(
    hearing: Hearing | undefined,
    sent: readonly SentKey[],
    since: number | undefined,
    then: 'typing on' | 'end of a text' | 'no text',
  ): Promise<number | null> {
    if (sent.length === 0) {
      return null;
    }
    const began = since ?? Number.NEGATIVE_INFINITY;
    const heard = await this.heardOf(hearing, sent, () => began);
    if (heard === null) {
      return null;
    }
    const goesOn = then === 'typing on';
    const entered = sent.at(-1)?.key === 'Enter';
    if (heard.is === 'gone') {
      if (goesOn || (then === 'end of a text' && !entered)) {
        throw unheard('the page is another one now');
      }
      return null;
    }
    if (heard.is === 'list' && entered) {
      // It closed the list, and what came may well be what the page made of the choice.
      return null;
    }
    if (heard.is !== 'heard') {
      throw unheard('nobody can tell which keys the page was given');
    }
    if (sent[heard.count - 1]?.waits === true) {
      throw unheard('an accent reached the page without its letter');
    }
    if (heard.doubt === true) {
      throw unheard('the page heard a key whose letter may not have gone in');
    }
    const first = sent[heard.count];
    if (first !== undefined && first.at < began - KEY_SAFE_MS) {
      throw unheard('the page did not hear keys that must have reached it');
    }
    if (heard.moved && (goesOn || first !== undefined)) {
      throw unheard('the page put its focus elsewhere before the text was whole');
    }
    if (then !== 'no text' && heard.changed && heard.count > 0 && (goesOn || first !== undefined)) {
      throw unheard('the page may have changed or selected what was typed');
    }
    // Firefox may hold it still, unheard, and join it to the next key (16 of 24, measured).
    if (sent.slice(heard.count).some((key) => key.key === DEAD)) {
      throw unheard('an accent was lost, and may still wait for its letter');
    }
    return first === undefined ? null : heard.count;
  }

  /**
   * As {@link Human.lostOf}, once the last key came up: a window may have
   * begun to come with that one. Where nothing came in front since the first
   * key, a page that hears not all is taken as it is: it may hear none of its
   * keys, or the browser took them. Where something did, it has to have
   * heard them all.
   */
  private async lostAtEnd(
    hearing: Hearing | undefined,
    sent: readonly SentKey[],
    watched: Watched,
    text: boolean,
  ): Promise<number | null> {
    const { cover } = this.parts;
    if (hearing === undefined || cover === undefined || sent.length === 0) {
      return null;
    }
    const interrupted = () => this.interrupted(watched);
    const whole = (said: HeardKeys | null) =>
      said?.is === 'heard' && said.count === sent.length && said.doubt !== true;
    // Nothing came yet: what does from now on takes no key sent well before now.
    const now = () => this.clock.now();
    let told = false;
    const calm = () => told && !interrupted();
    const lacks = (said: HeardKeys | null) =>
      cover.mayBe?.() === true && said?.is === 'heard' && said.count < sent.length && !said.moved;
    /** Fails where the page lacks keys that a tab nobody tells of may have had (F531). */
    const elsewhere = (said: HeardKeys | null) => {
      if (lacks(said)) {
        throw unheard('a tab the page opened may have had the keys');
      }
    };
    let latest: HeardKeys | null = null;
    const noting: Hearing = {
      heard: async (...asking) => (latest = await hearing.heard(...asking)),
      end: () => undefined,
    };
    const asked = this.heardOf(noting, sent, now, () => interrupted() || calm());
    const within = watched.behind ? undefined : this.parts.ear?.toldWithinMs;
    let heard: HeardKeys | null;
    if (within === undefined) {
      heard = await asked;
    } else {
      // A page on its way to another one answers only once it is there.
      const rest = this.clock.sleep(Math.max(0, (sent.at(-1)?.at ?? 0) + within - now()));
      heard = await Promise.race([
        asked,
        rest.then(() => {
          told = true;
          return null;
        }),
      ]);
    }
    if (whole(heard)) {
      return null;
    }
    if (calm()) {
      if (lacks(latest)) {
        // It may have been busy since it said so: asked once more, and not waited for either.
        const rest = this.clock.sleep(KEYS_HEARD_MS).then(() => null);
        elsewhere(await Promise.race([this.ask(hearing, sent, now()), rest]));
      }
      return null;
    }
    const then = text ? 'end of a text' : 'no text';
    if (!interrupted() && watched.behind) {
      // None of these keys went out near a window: one the page did not hear is not explained by it.
      return this.lostOf(hearing, sent, Number.POSITIVE_INFINITY, then);
    }
    // A window that was there before may have come to the front again. A page that an `Enter` just
    // led to may have no focus for a moment either, and the one before is gone then.
    let said = heard;
    for (let look = 1; !interrupted() && said?.is !== 'gone' && said?.is !== 'list'; look += 1) {
      if (whole(said)) {
        break;
      }
      if ((await cover.elsewhere?.()) !== true) {
        // That window gave the focus back, and the same page still lacks the keys it took.
        if (look > 1 && said?.is === 'heard' && !interrupted()) {
          throw unheard('another window had the keys');
        }
        break;
      }
      if (look === ELSEWHERE_LOOKS && !interrupted()) {
        throw unheard('another window has the keys');
      }
      await this.clock.sleep(ELSEWHERE_REST_MS);
      said = await this.ask(hearing, sent, now());
    }
    if (!interrupted()) {
      elsewhere(said);
      return null;
    }
    const since = cover.cameAt?.(watched.seen);
    await this.uncovered();
    watched.seen = this.came();
    watched.behind = true;
    return this.lostOf(hearing, sent, since, then);
  }

  /** Waits, and stops waiting once `signal` is aborted. */
  private pause(ms: number, signal: AbortSignal | undefined): Promise<void> {
    if (signal === undefined) {
      return this.clock.sleep(ms);
    }
    if (signal.aborted) {
      return Promise.resolve();
    }
    return new Promise<void>((resolve) => {
      const done = () => {
        signal.removeEventListener('abort', done);
        resolve();
      };
      signal.addEventListener('abort', done);
      void this.clock.sleep(ms).then(done);
    });
  }

  /**
   * Presses one key, with the modifiers the keyboard needs for it. A
   * character the layout makes with a dead key, or has no key for, is
   * typed as `type` types it: the dead key and then the letter, or on a
   * key lent before the press (browser-07).
   */
  async press(key: string): Promise<void> {
    const levels = this.parts.device.levelsOf(key);
    // One character, never a key's name (`Enter`, `F13`): a name the
    // layout lacks is refused by the keyboard, as before.
    const character = Array.from(key).length === 1;
    if (character && (levels.compose !== null || !levels.onLayout)) {
      await this.parts.surface.heeded?.();
      return this.type(key, { typos: false });
    }
    return this.chord(
      [...(levels.shift ? ['Shift'] : []), ...(levels.altGr ? ['AltGraph'] : [])],
      key,
    );
  }

  /** Whether the persona's keyboard has a key for a character, with no accent before it and none lent. */
  types(character: string): boolean {
    const { compose, onLayout } = this.parts.device.levelsOf(character);
    return compose === null && onLayout;
  }

  /**
   * Shuts the window of a field's own that lies over the page (F544). The
   * page is not asked for the key: that window takes it.
   */
  async shutPicker(): Promise<void> {
    await this.chord([], 'Escape', false);
  }

  /** The physical key a key is pressed on: modifiers by their name. */
  private physicalOf(key: string): string {
    return key === 'Shift' || key === 'AltGraph' || key.startsWith('Dead:')
      ? key
      : physicalKey(key, this.parts.device.levelsOf(key));
  }

  /**
   * Waits before a key, for as long as a hand takes after what it did
   * last. After a key (F244: a `select`'s arrows followed one another
   * with no gap, each press as the last key came up): a key interval from
   * the last press (60 to 220 ms around the persona's median), or for the
   * same key tapped again a slower repeat (140 to 300 ms), and on the same
   * key not before a moment after it came up (15 to 45 ms, F202). After
   * the mouse (a click, the wheel): the time the hand takes from the mouse
   * to the keyboard (250 to 700 ms; the review of #115: the first arrow of
   * a `select` followed its click within milliseconds). Drawn for every
   * key that follows either, so the stream does not depend on the clock:
   * after a key its gap and its release's wait, after the mouse the way to
   * the keyboard, each drawn again while outside its bounds; a key the hand
   * did nothing before draws nothing. A key is the same as the last with
   * or without the modifiers either was pressed with (`Tab`, then
   * `Shift+Tab`: one finger on one key; F270, where the two were two
   * keys), and any key the two share, a modifier too (`Shift` of `A` and
   * of `B`), goes down a moment after it last came up (F270: `Shift` went
   * down again as it came up).
   *
   * @param physical the key, as {@link physicalKey} names it.
   * @param modifiers the modifiers that go down before it, by name.
   */
  private async beforeKey(
    physical: string,
    modifiers: readonly string[],
    signal?: AbortSignal,
    random: SeededRandom = this.stream,
  ): Promise<void> {
    const last = this.lastInput;
    const { profile } = this.parts;
    let at = Number.NEGATIVE_INFINITY;
    if (last?.kind === 'pointer') {
      at = last.at + drawHandTravel(profile, random);
    } else if (last?.kind === 'key') {
      const same = physical === last.key;
      const gap = same ? drawKeyRepeat(profile, random) : drawKeyInterval(profile, random);
      const repress = random.uniform(REPRESS_MS[0], REPRESS_MS[1]);
      at = last.downAt + gap;
      for (const key of [physical, ...modifiers]) {
        const up = last.ups.get(key);
        if (up !== undefined) {
          at = Math.max(at, up + repress);
        }
      }
    }
    const { away } = this;
    if (away !== null) {
      // Back from a tab in front of the page: the hand comes from the mouse.
      this.away = null;
      at = Math.max(at, away.at + drawHandTravel(profile, away.random));
    }
    if (!Number.isFinite(at)) {
      return;
    }
    const wait = at - this.clock.now();
    if (wait > 0) {
      await this.pause(wait, signal);
    }
  }

  /**
   * Presses a key while holding others, as for a keyboard shortcut.
   *
   * @param page whether the key is for the page, which is asked then whether it was given it.
   * @param last asked right before the first key goes down: what it throws leaves all of them up.
   * @throws {BehaviorError} `tab_left` when it was a `Tab` that left the page; `unheard` when the
   *   page was not given the key.
   */
  async chord(
    modifiers: readonly string[],
    key: string,
    page = true,
    last?: () => void,
  ): Promise<void> {
    const { cover } = this.parts;
    let random = this.stream;
    let lost = false;
    for (;;) {
      let hearing: Hearing | undefined;
      try {
        const sent: SentKey[] = [];
        const watched = await this.pressChord(modifiers, key, random, sent, async () => {
          hearing = page ? await this.parts.ear?.begin() : undefined;
          last?.();
        });
        const { at } = sent.at(-1) ?? { at: 0 };
        if (key === 'Tab' && (await this.tabLeft(at, () => this.interrupted(watched)))) {
          await this.backByTab(modifiers.includes('Shift'));
          throw new BehaviorError('tab_left', TAB_LEFT);
        }
        watched.behind = lost;
        if ((await this.lostAtEnd(hearing, sent, watched, false)) === null) {
          return;
        }
        if (lost) {
          throw new BehaviorError('unheard', 'the page was not given the key, pressed twice');
        }
        // The page was not given it, or its modifiers alone: the whole of it again.
        lost = true;
        random = cover?.random() ?? random;
      } catch (thrown) {
        if (!(thrown instanceof InputCovered) || cover === undefined) {
          throw thrown;
        }
        // Something came in front before the key went out (F282): the whole
        // of it again, once the page is back.
        random = cover.random();
      } finally {
        hearing?.end();
      }
    }
  }

  /**
   * Presses the browser's own keys for the page before: `Alt` and the left
   * arrow, or `Command` and `[` on a Mac, where the first would move a caret
   * by a word (F576). Where the layout has the bracket only with another key
   * held, as the German one, a Mac's hand presses the first all the same.
   *
   * @param last as in {@link Human.chord}.
   */
  async goBack(shortcutKey: 'Control' | 'Meta', last?: () => void): Promise<void> {
    const { shift, altGr, onLayout } = this.parts.device.levelsOf('[');
    if (shortcutKey === 'Meta' && onLayout && !shift && !altGr) {
      await this.chord(['Meta'], '[', true, last);
    } else {
      await this.chord(['Alt'], 'ArrowLeft', true, last);
    }
  }

  private async pressChord(
    modifiers: readonly string[],
    key: string,
    random: SeededRandom,
    sent: SentKey[],
    listen: () => Promise<void>,
  ): Promise<Watched> {
    const { device, profile } = this.parts;
    const physical = physicalKey(key, device.levelsOf(key));
    await this.uncovered();
    await this.parts.surface.heeded?.();
    await this.beforeKey(physical, modifiers, undefined, random);
    // All of it is drawn now: a press that is broken off draws as many.
    const rests = modifiers.map(() => random.uniform(35, 95));
    const hold = Math.max(35, random.normal(profile.typing.hold, 14));
    const lifts = modifiers.map(() => random.uniform(10, 60));
    this.lastInput = null;
    // When the key and each modifier came up (F270).
    const ups = new Map<string, number>();
    // Keys down, in the order they went down: a display that refuses a
    // key half way leaves none of the others down.
    const down: string[] = [];
    const watched: Watched = { seen: this.came(), behind: false };
    const interrupted = () => this.interrupted(watched);
    await listen();
    try {
      for (const [nth, modifier] of modifiers.entries()) {
        await device.keyDown(modifier, interrupted);
        down.push(modifier);
        sent.push({ place: 0, key: modifier, waits: false, at: this.clock.now() });
        await this.clock.sleep(rests[nth] ?? 0);
      }
      await device.keyDown(key, interrupted);
      down.push(key);
      const downAt = this.clock.now();
      // What a letter gives with a modifier is the layout's: any one is taken for it.
      // As a command it gives none.
      const command = modifiers.some((modifier) => modifier !== 'Shift' && modifier !== 'AltGraph');
      const letter = command ? `${modifiers.join('+')}+${key}` : null;
      const heard = key.length === 1 && modifiers.length > 0 ? letter : key;
      sent.push({ place: 0, key: heard, waits: false, at: downAt });
      const held = [...modifiers].reverse();
      // Of a Mac's Command the hand lets go before the key, of any other after it.
      const order = modifiers.includes('Meta') ? [...held, key] : [key, ...held];
      for (const [nth, up] of order.entries()) {
        await this.clock.sleep(nth === 0 ? hold : (lifts[nth - 1] ?? 0));
        await device.keyUp(up);
        down.splice(down.indexOf(up), 1);
        ups.set(up === key ? physical : up, this.clock.now());
      }
      await device.flush();
      this.counts.keys += 1 + modifiers.length;
      this.lastInput = { kind: 'key', key: physical, downAt, ups };
      return watched;
    } finally {
      for (const held of down.reverse()) {
        await device.keyUp(held).catch(() => undefined);
      }
    }
  }

  /** How long this persona would stay on a page when nobody says. */
  drawDwell(): number {
    return drawDwell(this.parts.profile, this.stream);
  }

  /**
   * How long this persona stays on a page a paced flow arrived on (spec
   * §10.5): around the flow's median or the persona's own, never below the
   * flow's floor. Drawn from the stream of the request, so the same seeds
   * give the same flow.
   */
  drawPacedDwell(pace: DwellPace): number {
    return drawPacedDwell(pace, this.parts.profile, this.stream);
  }

  /** How long this persona takes before its next action on the page it is on. */
  drawThinking(): number {
    return drawThinking(this.parts.tempo ?? DEFAULT_TEMPO, this.stream);
  }

  /**
   * Waits until the hand comes over a page it has not moved over yet: once
   * that draws, and about as long as this persona takes to its next action,
   * drawn again while `end` is over by then. What came in front meanwhile is
   * closed first, so that the hand comes over the page and not over that.
   */
  private async arrives(end: number): Promise<void> {
    await this.seeing();
    await this.clock.sleep(this.drawComing(end - this.clock.now()));
    try {
      await this.uncovered();
    } catch (thrown) {
      // A window that stays ends what follows only where that is not for it.
      if (!this.stays) {
        throw thrown;
      }
    }
    await this.reachable();
  }

  private drawComing(within: number): number {
    for (let draw = 0; draw < MAX_REDRAWS; draw += 1) {
      const drawn = this.drawThinking();
      if (drawn < within) {
        return drawn;
      }
    }
    return this.stream.uniform(0, Math.max(0, within));
  }

  /**
   * Spends time on the page. With `wander`, the idle hand moves the mouse a
   * little every few seconds, inside the page. With `comes`, a hand that has
   * not moved over this document yet does so once, about as long after the
   * dwell began as this persona takes to its next action (F724): the dwell
   * ends later by what of that movement did not fit into it, and no more.
   */
  async dwell(
    ms: number,
    options: { readonly wander: boolean; readonly comes?: boolean },
  ): Promise<void> {
    const { profile, surface } = this.parts;
    const random = this.stream;
    const end = this.clock.now() + ms;
    if (options.comes === true && !this.touched && ms > 0) {
      await this.arrives(end);
      await this.overPage(await surface.metrics());
    }
    while (this.clock.now() < end) {
      const left = end - this.clock.now();
      const pause = random.uniform(profile.wander[0], profile.wander[1]) * 1000;
      if (!options.wander || pause >= left) {
        await (this.parts.rest?.(left) ?? this.clock.sleep(left));
        return;
      }
      await this.clock.sleep(pause);
      const metrics = await surface.metrics();
      const area = { ...metrics.origin, ...metrics.viewport };
      const path = planWander(await this.position(), area, profile, random);
      if (path.samples.length > 0 && path.duration < end - this.clock.now()) {
        await this.play(path);
        this.counts.wanders += 1;
      }
    }
  }
}
