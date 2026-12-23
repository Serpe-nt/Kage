import type { PdfOptions } from '@kage/contract';
import {
  EngineError,
  PrintUnavailable,
  childGrant,
  currentGrant,
  withInputGrant,
  type InputDevice,
} from '@kage/engine-core';

import type { BrowserPrints, PrintedFile } from './print-watch.js';

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * The keyboard shortcut a person prints a page with, `Control` and `p`, on
 * `device`: the gated device, so that it acts only for a step or request
 * whose input grant is still active (QA round four input-01, the review of
 * #96). `Control` is let up whatever happened to the `p`.
 *
 * @param sent called right before the `p` goes out, and only where the gate lets it: from then on the browser may print.
 */
export async function pressPrint(
  device: InputDevice,
  wait: (ms: number) => Promise<void> = sleep,
  sent: () => void = () => undefined,
): Promise<void> {
  await device.keyDown('Control');
  try {
    await wait(60);
    if (currentGrant()?.active === true) {
      sent();
    }
    await device.keyDown('p');
    await wait(70);
    await device.keyUp('p');
    await wait(40);
  } finally {
    await device.keyUp('Control');
  }
  await device.flush();
}

/**
 * What a print of Firefox does not follow, in a sentence. Every print is
 * made as the browser was launched, with the persona's screen as its page
 * (F340): no paper size is ever the one asked for, the default neither.
 */
export function ignoredPdfOptions(options: PdfOptions): string {
  const page =
    'Firefox prints on a page of the size of the visitor\u2019s screen, whatever `format` and `landscape` ask for';
  return options.print_background === false ? `${page}, and always with backgrounds` : page;
}

/** How often a print looks whether something came. */
const PRINT_LOOK_MS = 20;

/** How long the last words of the browser may be under way: what its documents said, and its files. */
const PRINT_SETTLE_MS = 20;

/**
 * How long a print may take, its wait for the print before it included
 * (the review of #116): less than the session's limit for a PDF (two read
 * limits, 20 s, counted from when the print is asked), so that a print the
 * browser never wrote fails as such, never as a page whose renderer is
 * stuck.
 */
const PRINT_BUDGET_MS = 18_000;

/**
 * How long Firefox may take to begin a print once its keys went out (the
 * review of #116). After this long nobody knows whether it still comes:
 * this browser prints nothing more.
 */
const PRINT_LOST_MS = 120_000;

/** The least time a print that waited for another must have left for its own page; with less it presses nothing. */
const PRINT_LEAST_MS = 2_000;

/** How long a print's file may be there before any document is known to have told of it. */
const PRINT_UNTOLD_MS = 2_000;

/** The clocks and the waits of a print. */
export interface PrintClock {
  /** The time now, in milliseconds, of a clock no change of the machine's time moves (the review of #116). */
  now(): number;
  /** The machine's time now, as the pages' clocks say it. */
  date(): number;
  /** Waits `ms` milliseconds. */
  wait(ms: number): Promise<void>;
}

const realClock: PrintClock = {
  now: () => performance.now(),
  date: () => Date.now(),
  wait: sleep,
};

/** What a print asks the browser with: the keys, and where it says that `Control` and `p` are about to reach it. */
export type PrintPress = (sent: () => void) => Promise<void>;

/** The keys of one print, as they go. */
interface Press {
  /** When the key that prints went out, in the pages' clock: from then on the print may begin; `null` before. */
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
 * print's own file (F252, F262). Every print of a browser ends in one file,
 * whose name Firefox reads when it starts, a page's own `window.print()`
 * and one of a page that is gone by now too. So a print is told by the
 * temporary file Firefox makes as it begins, and by what the documents say
 * ({@link BrowserPrints}):
 *
 * - Before the keys go out, every print a document told of has its file.
 * - From the `p` on, exactly one print is told of in all tabs and frames,
 *   and it is the open document's, not called by its handler of that key.
 * - When the document answers after that, its print's file is there, and
 *   exactly one file came since the keys. That one is held open and read,
 *   whatever lands over it later.
 *
 * Whenever anything else is seen, the print is refused and the browser
 * prints nothing more: a PDF is left out rather than taken from another
 * page. One thing is not told apart: where the page keeps the keys from the
 * browser, or Firefox drops them, and the same document prints itself just
 * then, its own `window.print()` is taken for the print asked for. That is
 * the same page in the same tab, as it showed itself to that print.
 *
 * A print belongs to the step or request that asked for it (its input
 * grant): once that ended, the print hands nothing over, and once the
 * print ended, it presses nothing more. From its keys on, the browser is
 * one to replace ({@link PdfPrinter.worn}) until the file was handed over or
 * the print is known to have begun, and never by the time alone (the
 * reviews of #116): a page may keep the keys from the browser. A print
 * asked for meanwhile waits for that within its own time. One that has not
 * begun within {@link PRINT_LOST_MS} is lost: the browser prints nothing
 * more.
 */
export class PdfPrinter {
  /** Whether a print is under way, or one that ended may still begin. */
  private busy = false;
  /** Why this browser prints nothing more, once it does not. */
  private gone: string | null = null;
  /**
   * Whether the keys of a print went out and nobody knows yet that it
   * began. Set as the keys go out, so that a print cut off is seen at once
   * and not at its next look.
   */
  private awaited = false;
  /** Whether the browser closed. */
  private closed = false;

  /**
   * @param prints what the browser prints.
   * @param press asks the browser to print, as a person does; it calls `sent` right before the key that prints.
   * @param clock the clocks and the waits; the real ones by default.
   * @param budgetMs how long a print may take, its wait for the one before included.
   * @param lostMs how long after its keys a print may still begin.
   */
  constructor(
    private readonly prints: BrowserPrints,
    private readonly press: PrintPress,
    private readonly clock: PrintClock = realClock,
    private readonly budgetMs: number = PRINT_BUDGET_MS,
    private readonly lostMs: number = PRINT_LOST_MS,
  ) {}

  /**
   * Why the browser must be replaced before its next operation that loads
   * pages: the keys of a print went out, and nobody knows what came of them
   * (the third and fourth reviews of #116). So a print under way says it
   * too; one that was handed its file does not. `null` while the browser
   * need not be replaced, and again once the print began.
   */
  get worn(): string | null {
    return (
      this.lost ??
      (this.awaited
        ? 'a print ended without its file, which Firefox may still write beside the next one’s'
        : null)
    );
  }

  /** Why nothing more is printed until the browser was replaced; `null` while prints go on. */
  get lost(): string | null {
    return this.gone;
  }

  /** Ends the prints under way: the browser closes. */
  close(): void {
    this.closed = true;
  }

  /** Whether every print that was told of has its file, and no other file is there. */
  private even(): boolean {
    return this.prints.files() === this.prints.heard.length;
  }

  /** Fails a print in a browser where one may go unheard. */
  private listening(sent: boolean): void {
    if (this.prints.deaf) {
      throw this.refuse(
        'a page before this one, or a frame in a process of its own, may have printed unheard',
        sent,
      );
    }
    if (this.prints.strangers) {
      throw this.refuse('a tab nobody asked for was there, and may have printed', sent);
    }
  }

  /** Fails a print whose file nobody can be sure of, and every later one of this browser. */
  private refuse(why: string, sent: boolean): PrintUnavailable {
    this.gone = `${why}: whose file Firefox wrote is not certain, so none is taken`;
    return new PrintUnavailable(this.gone, sent);
  }

  /**
   * Prints the page and reads its file.
   *
   * @throws PrintUnavailable when the print before it left it no time, the browser wrote no file in time, the print's file is not certain, or the browser prints nothing more.
   * @throws EngineError `internal` when the step or request that asked ended first (or there is none), or the browser closed.
   */
  async print(): Promise<Buffer> {
    const { clock, prints } = this;
    const deadline = clock.now() + this.budgetMs;
    const grant = currentGrant();
    /** Fails a print that nobody waits for any more. */
    const asked = () => {
      if (this.closed || grant?.active !== true) {
        throw new EngineError('internal', 'the step or request that asked for the PDF has ended');
      }
    };
    asked();
    while (this.busy) {
      if (clock.now() >= deadline - PRINT_LEAST_MS) {
        throw new PrintUnavailable('the print before it is still running');
      }
      await clock.wait(PRINT_LOOK_MS);
      asked();
    }
    if (this.gone !== null) {
      throw new PrintUnavailable(this.gone);
    }
    this.busy = true;
    // The keys have a grant of their own inside the print's, taken back
    // when the print ends: keys that wait for the display are not pressed
    // later, in the page the tab shows by then.
    const keys = childGrant();
    const press: Press = { sent: null, over: null, refused: null };
    const expired = () =>
      new PrintUnavailable(
        `Firefox wrote no PDF within ${String(this.budgetMs)} ms`,
        press.sent !== null,
      );
    /** Waits until `look` finds something, for as long as the print has. */
    const until = async <T>(look: () => T | null): Promise<T> => {
      for (;;) {
        asked();
        const found = look();
        if (found !== null) {
          return found;
        }
        if (clock.now() >= deadline) {
          throw expired();
        }
        await clock.wait(PRINT_LOOK_MS);
      }
    };
    try {
      await prints.arm();
      asked();
      this.listening(false);
      // A document tells of its print before the file is there: a file nobody
      // told of stays one.
      let toldAt = clock.now();
      while (!this.even()) {
        if (prints.files() <= prints.heard.length) {
          toldAt = clock.now();
        }
        if (clock.now() >= Math.min(toldAt + PRINT_UNTOLD_MS, deadline - PRINT_LEAST_MS)) {
          throw this.refuse(
            prints.files() > prints.heard.length
              ? 'a page printed itself and nobody heard it'
              : 'a print of a page before this one has not come to its file',
            false,
          );
        }
        await clock.wait(PRINT_LOOK_MS);
        asked();
      }
      withInputGrant(keys, () =>
        this.press(() => {
          if (!this.even()) {
            throw new PrintUnavailable('the page printed itself as the keys were about to go out');
          }
          this.listening(false);
          prints.follow();
          press.sent = clock.date();
          this.awaited = true;
        }),
      ).then(
        () => {
          press.over = clock.now();
        },
        (why: unknown) => {
          press.over = clock.now();
          press.refused = { why };
        },
      );
      const keysAt = await until(() => {
        if (press.refused !== null) {
          throw press.refused.why;
        }
        const { sent } = press;
        return sent !== null && prints.heard.some((at) => at >= sent) ? sent : null;
      });
      const answer = settled(prints.own());
      const told = await until(() => {
        if (answer.failed !== null) {
          throw this.refuse('the page went as it was printed', true);
        }
        return answer.value;
      });
      await clock.wait(PRINT_SETTLE_MS);
      asked();
      const own = told.is.filter((print) => print.at >= keysAt);
      const after = () => prints.heard.filter((at) => at >= keysAt);
      if (after().length > 1) {
        // A frame that came only now tells whose it is.
        await prints.arm();
        asked();
      }
      const all = after();
      this.listening(true);
      const files = prints.followed();
      const [file] = files;
      if (own.length !== 1 || all.length !== 1 || files.length !== 1 || !this.even()) {
        throw this.refuse(
          `after the keys ${String(all.length)} prints began, ${String(own.length)} of them of the open page, and ${String(files.length)} files came`,
          true,
        );
      }
      if (own[0]?.inKey === true) {
        throw this.refuse('the page printed itself as it was given the key', true);
      }
      if (file == null) {
        throw this.refuse('the print’s file went before it could be opened', true);
      }
      return await this.take(file, press, until);
    } finally {
      // Marked at once; what it lets up is let up on the side.
      void keys.revoke();
      await prints.leave().catch(() => undefined);
      if (this.awaited && this.lost === null) {
        void this.hold(press);
      } else {
        this.busy = false;
      }
    }
  }

  /** Reads the print's file once Firefox is done with it. */
  private async take(
    file: PrintedFile,
    press: Press,
    until: <T>(look: () => T | null) => Promise<T>,
  ): Promise<Buffer> {
    // The print began, and its file is known: nothing more is to come of its keys.
    this.awaited = false;
    await until(() => {
      if (press.refused !== null) {
        throw press.refused.why;
      }
      return press.over !== null && file.done() ? true : null;
    });
    const reading = settled(file.read());
    const data = await until(() => {
      if (reading.failed !== null) {
        throw reading.failed.why;
      }
      return reading.value;
    });
    if (!isWhole(data.is)) {
      throw new PrintUnavailable('Firefox gave the print up', true);
    }
    return data.is;
  }

  /**
   * Holds the next print for one that ended before anybody knew that it
   * began, until that is known. One that does not begin in time is lost.
   */
  private async hold(press: Press): Promise<void> {
    const { clock, prints } = this;
    const sent = press.sent ?? 0;
    const ended = clock.now();
    while (clock.now() < (press.over ?? ended) + this.lostMs) {
      await clock.wait(PRINT_LOOK_MS);
      if (this.closed) {
        return;
      }
      if (prints.heard.some((at) => at >= sent) && this.even()) {
        this.awaited = false;
        this.busy = false;
        return;
      }
    }
    this.gone = `Firefox began no print within ${String(this.lostMs)} ms of its keys, and may still begin it beside the next one`;
    this.busy = false;
  }
}
