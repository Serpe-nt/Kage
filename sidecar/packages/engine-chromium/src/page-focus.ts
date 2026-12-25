import type { Clicks } from '@kage/engine-core';

/** For how long the page is asked for its count before a press, at the most: the hand does not wait for a slow page. */
export const COUNT_LIMIT_MS = 100;

/** For how long a press may take to arrive for the focus to be let go. */
export const FREE_LIMIT_MS = 300;

/** For how much longer than the hand would the button stays down for that, at the most: a person's press is some 100 ms long. */
export const RELEASE_LIMIT_MS = 40;

/** For how long after a press the focus is the page's own at least: Chrome tells of a tab up to some 80 ms late (F357). */
export const OWN_MS = 300;

/** How often it is looked whether the page has the focus again, and how often once it has been without for a while. */
const LOOK_MS = 100;
const LATER_LOOK_MS = 1_000;
const LATER_AFTER_MS = 5_000;

/** For how long it is waited for that the page is held again, or seen to be without the focus, and how often it is looked. */
export const SETTLED_LIMIT_MS = 1_000;
const SETTLED_LOOK_MS = 50;

/** How often the page is asked whether the press arrived. */
const ARRIVED_LOOK_MS = 5;

/** How many presses the browser has given the document so far. */
export const PRESSES = `performance.eventCounts.get('mousedown')`;

/** Whether the document has the focus and is shown: the truth only while nobody holds it. */
export const HAS_FOCUS = `document.visibilityState === 'visible' && document.hasFocus()`;

/** What a {@link PageFocus} asks of its tab. */
export interface FocusedTab {
  /** Reads the page, unseen by it. */
  evaluate<T>(expression: string): Promise<T>;
  /** Has the driver hold the page focused and shown whatever is in front of it, or let go of it. */
  hold(on: boolean): Promise<unknown>;
  /** Whether the tab is there no more, or not the open one. */
  gone(): boolean;
  /** Told where the focus could not be held again. */
  failed(error: unknown): void;
}

/** The clock and its rests; injectable for tests. */
export interface FocusClock {
  now(): number;
  sleep(ms: number): Promise<void>;
}

const CLOCK: FocusClock = {
  now: () => performance.now(),
  sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
};

/**
 * Whose focus the open page has (ADR 0016). The driver holds every page
 * focused and shown, whatever is in front of it. From a click on, the page
 * has the browser's own focus instead, as on a person's desktop: what the
 * click opens takes it, and the page has it again as the persona goes back.
 *
 * The switch itself is never heard: it is made only while the page has the
 * browser's own focus, when both say the same.
 *
 * - Let go between the press and the release of the button, once the page
 *   was given the press: Chrome gives a page the focus with it. A page that
 *   was never clicked before is no exception.
 * - Held again once the page has the focus and is shown, {@link OWN_MS}
 *   after the release at the earliest. With a tab, a window or a dialog in
 *   front of it, that is when the persona is back.
 *
 * A press in a frame of another site is not counted by the page, and one
 * the page does not tell of in time changes nothing either: the driver
 * holds the page as ever.
 */
export class PageFocus implements Clicks {
  /** Whether the driver holds the page. */
  private held = true;
  /** Whether the button is down. */
  private down = false;
  private presses: number | null = null;
  private freeing: Promise<void> = Promise.resolve();
  /** Until when the focus stays the page's own. */
  private until = 0;
  private watching = false;
  private asking: Promise<boolean> | null = null;
  /** The browser's answer to the last holding. */
  private holding: Promise<void> = Promise.resolve();

  constructor(
    private readonly tab: FocusedTab,
    private readonly clock: FocusClock = CLOCK,
  ) {}

  /** Before the button goes down. */
  async before(): Promise<void> {
    this.presses = this.held ? await this.within(this.count(), COUNT_LIMIT_MS) : null;
  }

  /** The button went down. */
  pressed(): void {
    this.down = true;
    this.freeing = this.presses === null ? Promise.resolve() : this.free(this.presses);
  }

  /** Before the button goes up. */
  async beforeRelease(): Promise<void> {
    await this.within(this.freeing, RELEASE_LIMIT_MS);
  }

  /** The button went up. */
  released(): void {
    this.down = false;
    this.until = this.clock.now() + OWN_MS;
    if (!this.held && !this.watching) {
      void this.holdAgain();
    }
  }

  /** What `work` comes to; `null` where it fails or takes longer. */
  private within<T>(work: Promise<T>, ms: number): Promise<T | null> {
    return Promise.race([work.catch(() => null), this.clock.sleep(ms).then(() => null)]);
  }

  private count(): Promise<number> {
    return this.tab.evaluate<number>(PRESSES);
  }

  /** Lets go once the page was given the press. */
  private async free(before: number): Promise<void> {
    const end = this.clock.now() + FREE_LIMIT_MS;
    for (;;) {
      const count = await this.within(this.count(), Math.max(0, end - this.clock.now()));
      if (!this.down || count === null || this.clock.now() >= end) {
        return;
      }
      if (count > before) {
        break;
      }
      await this.clock.sleep(ARRIVED_LOOK_MS);
    }
    // From now on it is to be held again, whatever comes of this.
    this.held = false;
    await this.tab.hold(false).catch(() => undefined);
  }

  /** Whether the driver holds the page. */
  isHeld(): boolean {
    return this.held;
  }

  /**
   * Waits until the driver holds the page again, or the page is seen to be
   * without the focus; for a bounded time, as a page may not answer.
   */
  async settled(): Promise<void> {
    const end = this.clock.now() + SETTLED_LIMIT_MS;
    let without = 0;
    while (!this.held && !this.tab.gone() && this.clock.now() < end) {
      const has = await this.look();
      // Twice: a page that comes to the front has it a moment later.
      without = has === false ? without + 1 : 0;
      if (has === true || without === 2) {
        break;
      }
      await this.clock.sleep(SETTLED_LOOK_MS);
    }
    if (this.isHeld()) {
      // The watch may have asked for it only now.
      await this.within(this.holding, SETTLED_LIMIT_MS);
    }
  }

  /** Looks until the driver holds the page again. */
  private async holdAgain(): Promise<void> {
    this.watching = true;
    try {
      const later = this.clock.now() + LATER_AFTER_MS;
      while (!this.tab.gone() && (await this.look()) !== true) {
        await this.clock.sleep(this.clock.now() < later ? LOOK_MS : LATER_LOOK_MS);
      }
    } finally {
      this.watching = false;
    }
  }

  /**
   * Holds the page again where that says nothing new to it: where it has the
   * browser's own focus and is shown.
   *
   * @returns whether it has it, and is held then; `null` where that cannot be said now.
   */
  private async look(): Promise<boolean | null> {
    if (this.held) {
      return true;
    }
    if (this.pressedSince()) {
      return null;
    }
    // One question at a time: a page with a dialog of its own answers none until that is closed.
    this.asking ??= this.tab.evaluate<boolean>(HAS_FOCUS).finally(() => {
      this.asking = null;
    });
    const has = await this.within(this.asking, LATER_LOOK_MS);
    if (this.isHeld()) {
      return true;
    }
    // A press meanwhile lets go of it itself, or needs it let go still.
    if (has !== true || this.pressedSince()) {
      return has === false ? false : null;
    }
    this.held = true;
    this.holding = this.tab.hold(true).then(
      () => undefined,
      (error: unknown) => {
        if (!this.tab.gone()) {
          this.tab.failed(error);
        }
      },
    );
    await this.holding;
    // A click may have let go of it again before the browser answered.
    return this.isHeld() ? true : null;
  }

  /** Whether the button is down, or was a moment ago. */
  private pressedSince(): boolean {
    return this.down || this.clock.now() < this.until;
  }
}
