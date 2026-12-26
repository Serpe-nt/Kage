import type { PaperFormat, PdfOptions } from '@kage/contract';
import {
  EngineError,
  PLACE,
  PrintUnavailable,
  childGrant,
  currentGrant,
  withInputGrant,
  type InputDevice,
  type ShortcutKey,
} from '@kage/engine-core';

import type { KeysFile } from './print-dir.js';

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * The keyboard shortcut a person prints a page with, `Control` and `p`, or
 * `Meta`, a Mac's Command (F564), on `device`: the gated device, so that it
 * acts only for a step or request whose input grant is still active (QA round
 * four input-01, the review of #96). No key is left down, whatever happened.
 *
 * @param held the key held for it.
 * @param sent called right before the `p` goes out, and only where the gate lets it: from then on the browser may print. `false` keeps the `p` back.
 */
export async function pressPrint(
  device: InputDevice,
  wait: (ms: number) => Promise<void> = sleep,
  sent: () => boolean = () => true,
  held: ShortcutKey = 'Control',
): Promise<void> {
  await device.keyDown(held);
  const down: string[] = [held];
  try {
    await wait(60);
    // Without a grant the gate says so itself.
    if (currentGrant()?.active !== true || sent()) {
      await device.keyDown('p');
      down.push('p');
      await wait(70);
      // Of a Mac's Command the hand lets go before the letter, of Control after it.
      const first = held === 'Meta' ? held : 'p';
      await device.keyUp(first);
      down.splice(down.indexOf(first), 1);
    }
    await wait(40);
  } finally {
    for (const key of down.reverse()) {
      await device.keyUp(key);
    }
  }
  await device.flush();
}

/** What a paper is called in a sentence. */
const PAPER_NAMES: Readonly<Record<PaperFormat, string>> = { a4: 'A4', letter: 'US Letter' };

/**
 * What a print of Firefox did not follow of the options, in a sentence;
 * `null` where it is as asked. Every print is made as the browser was
 * launched: on the paper of the persona's Firefox, upright and with
 * backgrounds (F340).
 *
 * @param paper the paper the browser prints on.
 */
export function ignoredPdfOptions(options: PdfOptions, paper: PaperFormat): string | null {
  const ignored = [
    ...((options.format ?? 'a4') === paper ? [] : ['format']),
    ...(options.landscape === true ? ['landscape'] : []),
    ...(options.print_background === false ? ['print_background'] : []),
  ].map((name) => `\`${name}\``);
  return ignored.length === 0
    ? null
    : `the persona\u2019s Firefox prints on upright ${PAPER_NAMES[paper]}, with backgrounds, whatever ${ignored.join(' and ')} asked for`;
}

/**
 * How often in a row the page is put in front of the windows that come
 * meanwhile, before the keys go out all the same: a `p` is kept back then.
 */
const PRINT_FRONTS = 3;

/** How often a print looks whether something came. */
const PRINT_LOOK_MS = 20;

/**
 * How long a print may take, its wait for the print before it included
 * (the review of #116): less than the session's limit for a PDF (two read
 * limits, 20 s, counted from when the print is asked), so that a print the
 * browser never wrote fails as such, never as a page whose renderer is
 * stuck.
 */
const PRINT_BUDGET_MS = 18_000;

/**
 * How long Firefox may take to write a print once its keys went out (the
 * review of #116). After this long nobody knows whether it still comes:
 * this browser prints nothing more.
 */
const PRINT_LOST_MS = 120_000;

/** The least time a print that waited for another must have left for its own page; with less it presses nothing. */
const PRINT_LEAST_MS = 2_000;

/**
 * After how long a wait for a print's images another browser is taken to do
 * no better (F345). What the print waited before its turn came counts
 * (F463); one that waited for the print before it had less.
 */
const PRINT_IMAGES_MS = 10_000;

/** How often a page that is printed is asked what came of the keys, while it has nothing to say. */
const PRINT_ASK_MS = 500;

/**
 * For how long the key that prints may be down at the most, its way there and
 * back included, to have printed once for certain: the X server repeats a
 * key that is held for 660 ms.
 */
const PRINT_HELD_MS = 500;

/**
 * How long after its keys a page that was not given them is taken not to be
 * printed either (F572): the browser may print a page that lost the focus
 * just then and heard no key, and that says within this that it is printed.
 */
const PRINT_UNHEARD_MS = 1_500;

/** The clock and the waits of a print. */
export interface PrintClock {
  /** The time now, in milliseconds, of a clock no change of the machine's time moves (the review of #116). */
  now(): number;
  /** Waits `ms` milliseconds. */
  wait(ms: number): Promise<void>;
}

const realClock: PrintClock = {
  now: () => performance.now(),
  wait: sleep,
};

/**
 * What the open document says of the keys that print it: it began to be
 * printed, or it kept them from the browser; `unheard` where neither
 * happened and the browser counted no `p` there (F572); `open` where nobody
 * can tell, as a page may keep both events from every other listener. `null`
 * where it is not the document that was told to listen.
 */
export type PrintAnswer = 'printed' | 'kept' | 'unheard' | 'open' | null;

/** What a {@link PdfPrinter} asks of the open page. */
export interface PrintedPage {
  /** Where the browser writes a print of the shortcut in the open tab; `null` where that cannot be known. */
  file(): KeysFile | null;
  /** Puts the page in front and waits until the keys would reach it. */
  ready(): Promise<void>;
  /** How many windows and tabs came so far. */
  comings(): number;
  /** Has the open document note from now on what comes of the keys. */
  listen(): Promise<void>;
  /** What it noted. */
  answer(): Promise<PrintAnswer>;
}

/**
 * What a document runs to note what comes of the keys that print it, in the
 * driver's own world, whose names and listeners no page reads. Only what the
 * browser itself dispatches counts. A document that comes later knows
 * nothing of it.
 */
export const LISTEN_TO_PRINT = `(() => {
  const print = (window.kagePrint ??= {
    heard: (event) => {
      if (!event.isTrusted) {
        return;
      }
      if (event.type === 'beforeprint') {
        window.kagePrint.printed = true;
      } else if ((event.ctrlKey || event.metaKey) && event.key === 'p') {
        window.kagePrint.key = event;
      } else {
        window.kagePrint.others += 1;
      }
    },
  });
  print.printed = false;
  print.key = null;
  print.others = 0;
  print.downs = performance.eventCounts?.get('keydown');
  addEventListener('beforeprint', print.heard, true);
  addEventListener('keydown', print.heard, true);
})()`;

/**
 * What it noted, a {@link PrintAnswer}. A page that keeps the keys may print
 * itself, too. It was given no `p` where the browser counted no key more
 * than those it heard, none of them that one, and the keys do not go to a
 * frame, which counts for itself.
 */
export const PRINT_ANSWER = `(() => {
  const print = window.kagePrint;
  if (print === undefined) {
    return null;
  }
  if (print.key?.defaultPrevented === true) {
    return 'kept';
  }
  if (print.printed) {
    return 'printed';
  }
  const { win, below } = ${PLACE}();
  const given = performance.eventCounts?.get('keydown') - print.downs;
  return print.key === null && !below && win === window && given <= print.others ? 'unheard' : 'open';
})()`;

/** What a print asks the browser with: the keys, and where it says that the `p` is about to go out; it does not where that is `false`. */
export type PrintPress = (sent: () => boolean) => Promise<void>;

/** The keys of one print, as they go. */
interface Press {
  /** When the key that prints went out: from then on the print may begin; `null` before, and where it was kept back. */
  sent: number | null;
  /** When the press was over, by its end or its failure; `null` while it is not. */
  over: number | null;
  /** Why it failed, if it did. */
  refused: { readonly why: unknown } | null;
}

/** What a promise came to, for a print that looks at it between its waits. */
interface Settled<T> {
  value: { readonly is: T } | null;
  failed: { readonly why: unknown } | null;
}

function settled<T>(work: Promise<T>): Settled<T> {
  const seen: Settled<T> = { value: null, failed: null };
  work.then(
    (is) => {
      seen.value = { is };
    },
    (why: unknown) => {
      seen.failed = { why };
    },
  );
  return seen;
}

/** Whether the bytes are a whole PDF: Firefox gives a print up with part of its file written. */
function isWhole(data: Buffer): boolean {
  return data.subarray(-32).includes('%%EOF');
}

/**
 * Prints the open page with the shortcut a person uses, and hands over that
 * print's own file (F252, F262, F445).
 *
 * The pinned browser gives a print of the shortcut a file of its own name,
 * one for each tab ({@link KeysFile}, ADR 0021): a page's or a frame's
 * `window.print()`, which the profile prints silently, too, ends in another,
 * and so does a print of the shortcut in another tab or window. Nobody but
 * Kage presses keys in this browser, so that file is the print of some keys
 * of Kage's in this tab, and it has that name only once it is complete. What
 * is left to see is which keys, and which document they printed:
 *
 * - One print runs at a time. One that ended without its file may still get
 *   it, so the next one waits until it is there. Where the key was down for
 *   so long that it may have printed twice, the browser prints nothing more.
 * - The document that was told to listen just before the keys must be the
 *   open one still as the file is there. Else another one came, before the
 *   keys or after them.
 *
 * A print that loads images of its own has its file only once they came
 * (F345).
 *
 * A window or a tab that comes as the keys go out takes them from the page
 * (F572). One that is there before the `p` keeps it back. Where one took it,
 * the page says that it was given none. Either way the page is put in front
 * and the keys go out a second time, never a third. Where the `p` went out
 * twice so, the browser prints nothing more after that: the first may print
 * after all, and its file come in the place of a later one's.
 *
 * A print belongs to the step or request that asked for it (its input
 * grant): once that ended, the print hands nothing over, and once the
 * print ended, it presses nothing more. From its keys on, the browser is
 * one to replace ({@link PdfPrinter.worn}) until the file is there, and
 * never by the time alone (the reviews of #116): a page may keep the keys
 * from the browser. A print asked for meanwhile waits for that within its
 * own time. One that has no file within {@link PRINT_LOST_MS} is lost: the
 * browser prints nothing more.
 */
export class PdfPrinter {
  /** Whether a print is under way, or one that ended may still get its file. */
  private busy = false;
  /** Why this browser prints nothing more, once it does not. */
  private gone: string | null = null;
  /**
   * Whether the keys of a print went out and its file is not there yet. Set
   * as the keys go out, so that a print cut off is seen at once and not at
   * its next look.
   */
  private awaited = false;
  /** Whether the browser closed. */
  private closed = false;

  /**
   * @param page the open page.
   * @param press asks the browser to print, as a person does; it calls `sent` right before the key that prints.
   * @param clock the clock and the waits; the real ones by default.
   * @param budgetMs how long a print may take, its wait for the one before included.
   * @param lostMs how long after its keys a print may still get its file.
   */
  constructor(
    private readonly page: PrintedPage,
    private readonly press: PrintPress,
    private readonly clock: PrintClock = realClock,
    private readonly budgetMs: number = PRINT_BUDGET_MS,
    private readonly lostMs: number = PRINT_LOST_MS,
  ) {}

  /**
   * Why the browser must be replaced before its next operation that loads
   * pages: the keys of a print went out, and nobody knows what came of them
   * (the third and fourth reviews of #116). So a print under way says it
   * too; one whose file came does not. `null` while the browser need not be
   * replaced, and again once the print has its file.
   */
  get worn(): string | null {
    return (
      this.gone ??
      (this.awaited
        ? 'a print ended without its file, which Firefox may still write in place of the next one’s'
        : null)
    );
  }

  /** Why the browser prints nothing more, as it is now: it may change while a print waits. */
  private lost(): string | null {
    return this.gone;
  }

  /** Ends the prints under way: the browser closes. */
  close(): void {
    this.closed = true;
  }

  /**
   * Prints the page and reads its file.
   *
   * @param imagesMs after how long it waits no more for images the print itself loads (F345), nor for the print before it, if its own time does not end that first.
   * @param askedAt when the PDF was asked for, by the print's clock: what came before the print counts.
   * @throws PrintUnavailable when the print before it left it no time, the browser wrote no file in time, the page kept the keys, they printed another document, or the browser prints nothing more.
   * @throws EngineError `internal` when the step or request that asked ended first (or there is none), or the browser closed.
   */
  async print(
    imagesMs: number = Number.POSITIVE_INFINITY,
    askedAt: number = this.clock.now(),
  ): Promise<Buffer> {
    const { clock } = this;
    const deadline = askedAt + this.budgetMs;
    const imagesBy = askedAt + imagesMs;
    /** What went by before the print was this one's to make (F463). */
    const spentMs = clock.now() - askedAt;
    const grant = currentGrant();
    /** Fails a print that nobody waits for any more. */
    const asked = () => {
      if (this.closed || grant?.active !== true) {
        throw new EngineError('internal', 'the step or request that asked for the PDF has ended');
      }
    };
    asked();
    while (this.busy) {
      if (clock.now() >= Math.min(deadline - PRINT_LEAST_MS, imagesBy)) {
        throw new PrintUnavailable('the print before it is still running');
      }
      await clock.wait(PRINT_LOOK_MS);
      asked();
    }
    if (this.gone !== null) {
      throw new PrintUnavailable(this.gone);
    }
    const file = this.page.file();
    if (file === null) {
      throw new PrintUnavailable('nobody can tell which tab the page is in');
    }
    this.busy = true;
    // The keys have a grant of their own inside the print's, taken back
    // when the print ends: keys that wait for the display are not pressed
    // later, in the page the tab shows by then.
    const keys = childGrant();
    let press: Press = { sent: null, over: null, refused: null };
    /** Whether the key that prints went out. */
    let out = false;
    /** The windows and tabs there were before the page was last seen to have the keys. */
    let comings = 0;
    /** Whether the page said that it began to be printed. */
    let printing = false;
    /** Waits until `look` finds something, for as long as the print has. */
    const until = async <T>(look: () => T | null): Promise<T> => {
      for (;;) {
        asked();
        const found = look();
        if (found !== null) {
          return found;
        }
        if (clock.now() >= deadline) {
          throw new PrintUnavailable(
            `Firefox wrote no PDF within ${String(this.budgetMs)} ms`,
            press.sent !== null,
            // As long as another browser would wait for its images.
            printing &&
              press.sent !== null &&
              clock.now() - press.sent + spentMs >= PRINT_IMAGES_MS,
          );
        }
        await clock.wait(PRINT_LOOK_MS);
      }
    };
    /** What the page or the disk answers, for as long as the print has. */
    const answer = <T>(work: Promise<T>): Promise<T> => {
      const answering = settled(work);
      return until(() => {
        if (answering.failed !== null) {
          throw answering.failed.why;
        }
        return answering.value;
      }).then(({ is }) => is);
    };
    const ready = async () => {
      for (let front = 0; front < PRINT_FRONTS; front += 1) {
        // Before the page is looked at: a window that comes just after the
        // last look is not one the page is in front of (F665).
        comings = this.page.comings();
        await answer(this.page.ready());
        if (this.page.comings() === comings) {
          return;
        }
      }
    };
    try {
      await ready();
      // A page that goes just then has another in its place.
      const listens = () => this.page.listen();
      await answer(
        listens()
          .catch(listens)
          .catch((error: unknown) => {
            throw new PrintUnavailable(
              `the page went as it was to be printed: ${error instanceof Error ? error.message : String(error)}`,
            );
          }),
      );
      // Nothing of a print before is there to be taken for this one.
      await answer(this.drop(file));
      const lost = this.lost();
      if (lost !== null) {
        throw new PrintUnavailable(lost);
      }
      const before = new Set(file.writing());
      /** Whether Firefox writes no file that may be this print's. */
      const unwritten = () => file.writing().every((name) => before.has(name));
      const begin = () => {
        const going: Press = { sent: null, over: null, refused: null };
        press = going;
        const over = () => {
          going.over = clock.now();
          if (going.sent !== null && going.over - going.sent > PRINT_HELD_MS) {
            this.gone ??=
              'the key of a print was down for so long that it may have printed twice, and the second file may still come';
          }
        };
        withInputGrant(keys, () =>
          this.press(() => {
            if (this.page.comings() !== comings) {
              return false;
            }
            going.sent = clock.now();
            this.awaited = true;
            if (out) {
              this.gone ??=
                'the key of a print went out twice, a window having taken the first, and the file of that may still come';
            }
            out = true;
            return true;
          }),
        ).then(over, (why: unknown) => {
          over();
          going.refused = { why };
        });
      };
      const imagesOver = Math.min(deadline - PRINT_LEAST_MS, imagesBy);
      let asking: Settled<PrintAnswer> | null = null;
      let askAt = 0;
      let askedPageAt = 0;
      /** Waits for the file; `false` where the page was not given the keys, and nothing is to come of them. */
      const printed = () =>
        until(() => {
          if (press.refused !== null) {
            throw press.refused.why;
          }
          if (press.over === null) {
            return null;
          }
          if (press.sent === null) {
            return false;
          }
          if (file.there()) {
            // It is known: nothing more is to come of these keys.
            this.awaited = false;
            return true;
          }
          if (!printing && clock.now() >= askAt) {
            if (asking === null) {
              asking = settled(this.page.answer());
              askedPageAt = clock.now();
            }
            if (asking.value?.is === 'kept') {
              // As it would in another browser.
              throw new PrintUnavailable(
                'the page kept the keys that print it from the browser',
                true,
                true,
              );
            }
            printing = asking.value?.is === 'printed';
            if (
              asking.value?.is === 'unheard' &&
              askedPageAt >= press.over + PRINT_UNHEARD_MS &&
              this.page.comings() !== comings &&
              unwritten()
            ) {
              this.awaited = false;
              return false;
            }
            if (asking.value !== null || asking.failed !== null) {
              asking = null;
              askAt = clock.now() + PRINT_ASK_MS;
            }
          }
          // Only a page that is being printed waits for images; one whose file
          // may be under way since the keys has them.
          if (printing && clock.now() >= imagesOver && unwritten()) {
            const waited = Math.round(clock.now() - press.sent);
            throw new PrintUnavailable(
              `Firefox began to print the page and made no file within ${String(waited)} ms: an image of its print may not have come`,
              true,
              waited + spentMs >= PRINT_IMAGES_MS,
            );
          }
          return null;
        });
      begin();
      let came = await printed();
      if (!came && clock.now() < deadline - PRINT_LEAST_MS) {
        await ready();
        asking = null;
        askAt = 0;
        begin();
        came = await printed();
      }
      if (!came) {
        throw new PrintUnavailable(
          'a window that came as the page was to be printed took the keys that print it',
        );
      }
      const data = await answer(file.read());
      if (!isWhole(data)) {
        throw new PrintUnavailable('Firefox gave the print up', true);
      }
      if ((await answer(this.page.answer().catch(() => null))) === null) {
        // What the page does itself, in another browser too.
        throw new PrintUnavailable('the page went as it was printed', true, true);
      }
      return data;
    } finally {
      // Marked at once; what it lets up is let up on the side.
      void keys.revoke();
      if (this.awaited) {
        void this.hold(press, file);
      } else {
        await this.drop(file);
        this.busy = false;
      }
    }
  }

  /** Removes the files that are there: the next one is another print's. */
  private async drop(file: KeysFile): Promise<void> {
    await file.drop().catch((error: unknown) => {
      this.gone ??= `a printed file could not be removed: ${error instanceof Error ? error.message : String(error)}`;
    });
  }

  /**
   * Holds the next print for one that ended without its file, until that is
   * there. One that has none in time is lost.
   */
  private async hold(press: Press, file: KeysFile): Promise<void> {
    const { clock } = this;
    const ended = clock.now();
    while (clock.now() < (press.over ?? ended) + this.lostMs) {
      await clock.wait(PRINT_LOOK_MS);
      if (this.closed) {
        return;
      }
      if (file.there()) {
        await this.drop(file);
        this.awaited = false;
        this.busy = false;
        return;
      }
    }
    this.gone = `Firefox made no file of a print within ${String(this.lostMs)} ms of its keys, and may still make it in place of the next one’s`;
    this.busy = false;
  }
}
