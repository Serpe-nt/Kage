import {
  GatedInput,
  InputGrant,
  InputRevoked,
  PrintUnavailable,
  withInputGrant,
  type InputDevice,
} from '@kage/engine-core';
import { describe, expect, it, vi } from 'vitest';

import {
  PdfPrinter,
  ignoredPdfOptions,
  pressPrint,
  type PrintAnswer,
  type PrintClock,
  type PrintPress,
  type PrintedPage,
} from './pdf-printer.js';
import type { KeysFile } from './print-dir.js';

function recording(): { acts: string[]; device: InputDevice } {
  const acts: string[] = [];
  const note = (act: string) => {
    acts.push(act);
    return Promise.resolve();
  };
  return {
    acts,
    device: {
      screen: { width: 800, height: 600 },
      pointerPosition: () => Promise.resolve({ x: 0, y: 0 }),
      pointerMove: () => note('move'),
      buttonDown: (button) => note(`button down ${button}`),
      buttonUp: (button) => note(`button up ${button}`),
      wheelNotch: (direction) => note(`wheel ${direction}`),
      levelsOf: () => ({
        shift: false,
        altGr: false,
        onLayout: true,
        keycode: null,
        compose: null,
      }),
      prepare: () => Promise.resolve({ characters: [] }),
      unprepare: () => Promise.resolve(),
      keyDown: (key) => note(`down ${key}`),
      keyUp: (key) => note(`up ${key}`),
      flush: () => note('flush'),
      close: () => Promise.resolve(),
    },
  };
}

const quick = () => Promise.resolve();

describe('the print shortcut of a Firefox page (QA round four input-01, review of #96)', () => {
  it('presses Control and p through the gate for a step whose grant is active', async () => {
    const { acts, device } = recording();
    await withInputGrant(new InputGrant(), () => pressPrint(new GatedInput(device), quick));
    expect(acts).toEqual(['down Control', 'down p', 'up p', 'up Control', 'flush']);
  });

  it('holds Command in its place where it is told so, and lets it up (F564)', async () => {
    const { acts, device } = recording();
    await withInputGrant(new InputGrant(), () =>
      pressPrint(new GatedInput(device), quick, () => true, 'Meta'),
    );
    // Of Command the hand lets go first.
    expect(acts).toEqual(['down Meta', 'down p', 'up Meta', 'up p', 'flush']);
  });

  it('presses nothing for a pdf step whose grant was revoked, nor outside any request', async () => {
    const { acts, device } = recording();
    const grant = new InputGrant();
    await grant.revoke();
    await expect(
      withInputGrant(grant, () => pressPrint(new GatedInput(device), quick)),
    ).rejects.toBeInstanceOf(InputRevoked);
    await expect(pressPrint(new GatedInput(device), quick)).rejects.toBeInstanceOf(InputRevoked);
    expect(acts).toEqual([]);
  });

  it('keeps the p back where it is told so, and lets Control up (F572)', async () => {
    const { acts, device } = recording();
    await withInputGrant(new InputGrant(), () =>
      pressPrint(new GatedInput(device), quick, () => false),
    );
    expect(acts).toEqual(['down Control', 'up Control', 'flush']);
  });

  it('presses no p once the grant is revoked between the keys, and leaves no key down', async () => {
    const { acts, device } = recording();
    const grant = new InputGrant();
    const printing = withInputGrant(grant, () =>
      pressPrint(new GatedInput(device), async (ms) => {
        if (ms === 60) {
          // The step's grace ends while the hand holds Control.
          await grant.revoke();
        }
      }),
    );
    await expect(printing).rejects.toBeInstanceOf(InputRevoked);
    expect(acts).toEqual(['down Control', 'up Control', 'flush']);
  });
});

/** A print of the browser: when it begins, whose it is, and what its file holds. */
interface Printing {
  readonly data: string;
  /** After how many milliseconds it begins, and its `beforeprint` is told. */
  readonly after: number;
  /** How much later Firefox begins its file: the print loads images of its own (F345). */
  readonly fileAfter?: number;
  /** For how long Firefox writes it. */
  readonly takes?: number;
  /** Of a document that came into the tab just before it. */
  readonly other?: boolean;
  /** The page's own `window.print()`, whose file has another name. */
  readonly own?: boolean;
  /** Firefox gives it up: no file comes, or one that is not whole. */
  readonly given?: 'up' | 'half';
}

/**
 * A browser that prints, on a clock that moves by the waits, not by the time
 * the test takes.
 */
class FakeBrowser implements KeysFile, PrintedPage, PrintClock {
  readonly log: string[] = [];
  /** Whether the document that listens was printed since; `null` where none listens. */
  private printed: boolean | null = null;
  /** Whether the page says that it was given no key that prints. */
  unheard = false;
  /** The windows that came, and how often the page was put in front. */
  windows = 0;
  fronted = 0;
  /** Whether the page keeps the keys from the browser. */
  keeps = false;
  /** Whether the page keeps its events from every other listener. */
  silent = false;
  private clock = 0;
  private due: { at: number; run: () => void }[] = [];
  private data: string | null = null;
  private written: string[] = [];
  private count = 0;
  /** Whether the open page answers. */
  answers = true;
  /** Why its file cannot be removed. */
  stuck: Error | null = null;

  now = () => this.clock;
  wait = (ms: number) => {
    const until = this.clock + ms;
    for (;;) {
      this.due.sort((one, other) => one.at - other.at);
      const next = this.due[0];
      if (next === undefined || next.at > until) {
        break;
      }
      this.due.shift();
      this.clock = Math.max(this.clock, next.at);
      next.run();
    }
    this.clock = until;
    return new Promise<void>((resolve) => setImmediate(resolve));
  };
  private later(ms: number, run: () => void): void {
    this.due.push({ at: this.clock + ms, run });
  }

  /** Another document comes into the tab. */
  goes(after: number): void {
    this.later(after, () => {
      this.printed = null;
    });
  }

  begins(print: Printing): void {
    this.later(print.after, () => {
      if (print.other === true) {
        this.printed = null;
      } else if (this.printed !== null && !this.silent) {
        this.printed = true;
      }
      if (print.given === 'up') {
        return;
      }
      this.later(print.fileAfter ?? 0, () => {
        this.count += 1;
        const name = `${String(this.count)}.tmp`;
        this.written.push(name);
        this.later(print.takes ?? 0, () => {
          this.written = this.written.filter((other) => other !== name);
          if (print.own !== true) {
            this.log.push(`file of ${print.data}`);
            this.data = `${print.data}${print.given === 'half' ? '' : '%%EOF\n'}`;
          }
        });
      });
    });
  }

  /** A window comes. */
  opens(after: number): void {
    this.later(after, () => {
      this.windows += 1;
    });
  }

  ready = () => {
    this.fronted += 1;
    return Promise.resolve();
  };
  comings = () => this.windows;
  listen = () => {
    this.printed = false;
    return this.answers ? Promise.resolve() : new Promise<void>(() => undefined);
  };
  answer = (): Promise<PrintAnswer> => {
    if (this.printed === null) {
      return Promise.resolve(null);
    }
    if (this.keeps) {
      return Promise.resolve('kept');
    }
    return Promise.resolve(this.printed ? 'printed' : this.unheard ? 'unheard' : 'open');
  };
  file = (): KeysFile | null => this;
  there = () => this.data !== null;
  writing = () => this.written;
  read = () => {
    this.log.push(`read ${(this.data ?? '').split('%%EOF')[0] ?? ''}`);
    return Promise.resolve(Buffer.from(this.data ?? ''));
  };
  drop = () => {
    if (this.stuck !== null) {
      return Promise.reject(this.stuck);
    }
    this.data = null;
    return Promise.resolve();
  };
}

/** A printer whose nth keys make the browser begin the nth prints. */
function printing(...keys: readonly (readonly Printing[])[]) {
  const browser = new FakeBrowser();
  let presses = 0;
  const press: PrintPress = (sent) => {
    if (!sent()) {
      return Promise.resolve();
    }
    presses += 1;
    browser.log.push(`press ${String(presses)}`);
    for (const print of keys[presses - 1] ?? []) {
      browser.begins(print);
    }
    return Promise.resolve();
  };
  const printer = new PdfPrinter(browser, press, browser);
  return { browser, printer, presses: () => presses };
}

/** A print of a step whose grant is active. */
const printed = async (printer: PdfPrinter) =>
  (await withInputGrant(new InputGrant(), () => printer.print())).toString().split('%%EOF')[0];

const PAGE = { data: 'the page', after: 10 };

describe('the options of a PDF Firefox cannot follow (F340)', () => {
  it('are said where the PDF is another than was asked for, and only there', () => {
    // The default is A4.
    expect(ignoredPdfOptions({}, 'a4')).toBeNull();
    expect(ignoredPdfOptions({ format: 'letter', landscape: false }, 'letter')).toBeNull();
    expect(ignoredPdfOptions({}, 'letter')).toMatch(/upright US Letter, .* whatever `format` /);
    expect(ignoredPdfOptions({ format: 'letter' }, 'a4')).toMatch(/upright A4, .*`format` /);
    expect(
      ignoredPdfOptions({ format: 'letter', landscape: true, print_background: false }, 'letter'),
    ).toMatch(/whatever `landscape` and `print_background` asked for$/);
  });
});

describe('whose print a PDF is (F262, F445)', () => {
  it('is the file of the keys, read once it is there and removed then', async () => {
    const { browser, printer } = printing([{ ...PAGE, takes: 300 }]);
    expect(await printed(printer)).toBe('the page');
    expect(browser.log).toEqual(['press 1', 'file of the page', 'read the page']);
    expect(browser.there()).toBe(false);
    expect(printer.worn).toBeNull();
  });

  it.each([
    ['before the keys', -1],
    ['as they go out', 0],
    ['just after them', 5],
  ])('is no other print’s, one that began %s', async (_when, after) => {
    const receipt = { data: 'a receipt', own: true, after: Math.max(after, 0), fileAfter: 100 };
    const { browser, printer } = printing([...(after < 0 ? [] : [receipt]), PAGE]);
    if (after < 0) {
      browser.begins(receipt);
      await browser.wait(50);
    }
    expect(await printed(printer)).toBe('the page');
    expect(printer.worn).toBeNull();
  });

  it.each([[[]], [[{ ...PAGE, own: true }]]])(
    'is none where the page kept the keys from the browser, one that prints itself (%j) neither, and the page is kept',
    async (prints) => {
      const { browser, printer } = printing(prints);
      browser.keeps = true;
      await expect(printed(printer)).rejects.toMatchObject({
        message: expect.stringContaining('kept the keys') as string,
        sent: true,
        began: true,
      });
      expect(browser.now()).toBeLessThan(1_000);
      // Its keys may still come to a print, for all that is known.
      expect(printer.worn).toContain('ended without its file');
    },
  );

  it('is none where the keys printed another document, and the next one prints', async () => {
    const { printer } = printing([{ ...PAGE, other: true }], [PAGE]);
    await expect(printed(printer)).rejects.toMatchObject({
      message: expect.stringContaining('went as it was printed') as string,
      sent: true,
      began: true,
    });
    expect(printer.worn).toBeNull();
    expect(await printed(printer)).toBe('the page');
  });

  it('is the page’s where that lets nobody else hear that it is printed', async () => {
    const { browser, printer } = printing([{ ...PAGE, takes: 500 }]);
    browser.silent = true;
    expect(await printed(printer)).toBe('the page');
    expect(printer.worn).toBeNull();
  });

  it('is asked of another browser where the page began to be printed late and the time ran out', async () => {
    const { browser, printer } = printing([{ ...PAGE, takes: 60_000 }]);
    const { ready } = browser;
    browser.ready = async () => {
      await browser.wait(14_000);
      await ready();
    };
    await expect(printed(printer)).rejects.toMatchObject({ sent: true, began: false });
    expect(browser.now()).toBeLessThanOrEqual(18_100);
  });

  it('is none where the page went as it was printed', async () => {
    const { browser, printer } = printing([{ ...PAGE, takes: 500 }]);
    browser.goes(200);
    await expect(printed(printer)).rejects.toThrow('the page went as it was printed');
    expect(printer.worn).toBeNull();
  });

  it.each([0, 500, 3_000, 15_000])(
    'is the page’s where its print loads an image for %d ms (F345)',
    async (fileAfter) => {
      const { browser, printer } = printing([{ ...PAGE, fileAfter, takes: 100 }]);
      expect(await printed(printer)).toBe('the page');
      expect(browser.now()).toBeGreaterThanOrEqual(fileAfter);
      expect(printer.worn).toBeNull();
    },
  );

  it('is none within its time where its image never answers, and the browser is replaced (F345)', async () => {
    const { browser, printer, presses } = printing([{ ...PAGE, given: 'up' }]);
    await expect(printed(printer)).rejects.toMatchObject({
      message: expect.stringMatching(/made no file within 1[56]\d{3} ms/) as string,
      sent: true,
      began: true,
    });
    expect(browser.now()).toBeLessThanOrEqual(18_000 + 100);
    // Its file may still come: the browser is one to replace, and prints
    // nothing before that is known.
    expect(printer.worn).toContain('ended without its file');
    await expect(printed(printer)).rejects.toThrow('still running');
    expect(presses()).toBe(1);
  });

  it('waits for the images of a print no longer than it is told, and then says nothing of another browser (F345)', async () => {
    const { browser, printer } = printing([{ ...PAGE, given: 'up' }]);
    const within = (ms: number) => withInputGrant(new InputGrant(), () => printer.print(ms));
    await expect(within(4_000)).rejects.toMatchObject({ sent: true, began: false });
    const began = browser.now();
    expect(began).toBeLessThanOrEqual(4_200);
    // Nor longer for the print before it.
    await expect(within(3_000)).rejects.toThrow('the print before it is still running');
    expect(browser.now() - began).toBeLessThanOrEqual(3_100);
  });

  it('waits for a file that is being written, however long its images may take', async () => {
    const { printer } = printing([{ ...PAGE, takes: 9_000 }]);
    const data = await withInputGrant(new InputGrant(), () => printer.print(4_000));
    expect(data.toString()).toContain('the page');
  });

  it('waits for the images no longer where only a print from before the keys is being written', async () => {
    const { browser, printer } = printing([{ ...PAGE, given: 'up' }]);
    browser.begins({ data: 'a long receipt', own: true, after: 0, takes: 60_000 });
    await browser.wait(50);
    await expect(printed(printer)).rejects.toMatchObject({
      message: expect.stringContaining('an image of its print') as string,
      began: true,
    });
  });

  it('counts what came before the print against its time', async () => {
    const { browser, printer } = printing([{ ...PAGE, given: 'up' }]);
    await browser.wait(5_000);
    await expect(
      withInputGrant(new InputGrant(), () => printer.print(undefined, 1_000)),
    ).rejects.toMatchObject({ sent: true });
    expect(browser.now()).toBeLessThanOrEqual(19_100);
  });

  it.each([
    ['for an image', { given: 'up' }],
    ['for the end of its file', { takes: 60_000 }],
  ] as const)(
    'takes another browser to do no better where it waited %s and before its keys, too (F463)',
    async (_for, how) => {
      const { browser, printer } = printing([{ ...PAGE, ...how }]);
      await browser.wait(9_000);
      // Asked for 9 s ago: less than 10 s are left once the keys are out.
      await expect(
        withInputGrant(new InputGrant(), () => printer.print(undefined, 0)),
      ).rejects.toMatchObject({ sent: true, began: true });
      expect(browser.now()).toBeLessThanOrEqual(18_100);
    },
  );

  it('is never a file that was there before its keys', async () => {
    const { browser, printer } = printing([{ ...PAGE, takes: 300 }]);
    browser.begins({ data: 'a print of before', after: 0 });
    await browser.wait(50);
    expect(browser.there()).toBe(true);
    expect(await printed(printer)).toBe('the page');
    expect(browser.there()).toBe(false);
  });

  it('is the last of a browser whose key was down for so long that it may have printed twice', async () => {
    const browser = new FakeBrowser();
    const press = vi.fn<PrintPress>(async (sent) => {
      sent();
      browser.begins(PAGE);
      browser.begins({ ...PAGE, after: 680 });
      await browser.wait(700);
    });
    const printer = new PdfPrinter(browser, press, browser);
    expect(await printed(printer)).toBe('the page');
    expect(printer.worn).toContain('may have printed twice');
    await expect(printed(printer)).rejects.toMatchObject({ sent: false });
    expect(press).toHaveBeenCalledOnce();
  });

  it('presses nothing where nobody can tell which tab the page is in', async () => {
    const { browser, printer, presses } = printing([PAGE]);
    browser.file = () => null;
    await expect(printed(printer)).rejects.toThrow('which tab the page is in');
    expect(presses()).toBe(0);
    expect(printer.worn).toBeNull();
  });

  it('is no PDF where Firefox gave the print up', async () => {
    const { printer } = printing([{ ...PAGE, given: 'half' }], [PAGE]);
    await expect(printed(printer)).rejects.toMatchObject({
      message: 'Firefox gave the print up',
      sent: true,
    });
    expect(printer.worn).toBeNull();
    expect(await printed(printer)).toBe('the page');
  });

  it('presses nothing where the page does not answer', async () => {
    const { browser, printer, presses } = printing([PAGE]);
    browser.answers = false;
    await expect(printed(printer)).rejects.toMatchObject({ sent: false });
    expect(presses()).toBe(0);
    expect(printer.worn).toBeNull();
  });

  it('is of the page that came just then, and presses nothing where that goes, too', async () => {
    const { browser, printer, presses } = printing([PAGE], [PAGE]);
    const { listen } = browser;
    const goes = (times: number) => {
      let left = times;
      browser.listen = () =>
        left-- > 0 ? Promise.reject(new Error('context destroyed')) : listen();
    };
    goes(1);
    expect(await printed(printer)).toBe('the page');
    goes(2);
    await expect(printed(printer)).rejects.toMatchObject({
      name: 'EngineError',
      message: expect.stringContaining('context destroyed') as string,
      sent: false,
      began: false,
    });
    expect(presses()).toBe(1);
    expect(await printed(printer)).toBe('the page');
  });

  it('prints nothing more where a file cannot be removed: the next print would be given it', async () => {
    const { browser, printer, presses } = printing([PAGE], [PAGE]);
    browser.stuck = new Error('no such right');
    await expect(printed(printer)).rejects.toBeInstanceOf(PrintUnavailable);
    expect(printer.worn).toContain('could not be removed: no such right');
    expect(presses()).toBe(0);
  });
});

describe('a print whose keys a window took that came just then (F572)', () => {
  /** A browser where the nth keys make the nth prints, and a window comes with the first. */
  const taken = (...keys: readonly (readonly Printing[])[]) => {
    const made = printing(...keys);
    made.browser.unheard = true;
    // The keys go out some 60 ms after the print is asked for.
    made.browser.opens(100);
    return made;
  };

  it('is made by the same keys again, once the page is in front, and is the last of its browser', async () => {
    const { browser, printer, presses } = taken([], [PAGE], [PAGE]);
    expect(await printed(printer)).toBe('the page');
    expect(presses()).toBe(2);
    expect(browser.fronted).toBe(2);
    // The first keys may still print, for all that is known.
    expect(printer.worn).toContain('went out twice');
    await expect(printed(printer)).rejects.toThrow('went out twice');
    expect(presses()).toBe(2);
  });

  it('presses no key that prints while a window is there that came after the page was in front, and the next one prints', async () => {
    const browser = new FakeBrowser();
    const said: boolean[] = [];
    const printer = new PdfPrinter(
      browser,
      (sent) => {
        if (said.length === 0) {
          browser.windows += 1;
        }
        said.push(sent());
        if (said.at(-1) === true) {
          browser.begins(PAGE);
        }
        return Promise.resolve();
      },
      browser,
    );
    expect(await printed(printer)).toBe('the page');
    expect(said).toEqual([false, true]);
    expect(printer.worn).toBeNull();
    expect(await printed(printer)).toBe('the page');
  });

  it.each([
    ['first', 1],
    ['second', 2],
  ])(
    'goes to no window that comes just after the page was seen in front, for the %s keys (F665)',
    async (_which, nth) => {
      const { browser, printer, presses } = nth === 1 ? printing([PAGE]) : taken([], [PAGE]);
      const { ready } = browser;
      browser.ready = async () => {
        await ready();
        if (browser.fronted === nth) {
          // The print looks for the answer only some milliseconds later.
          browser.windows += 1;
        }
      };
      expect(await printed(printer)).toBe('the page');
      expect(presses()).toBe(nth);
      // Put in front of that one too, before any key.
      expect(browser.fronted).toBe(nth + 1);
    },
  );

  it('is none where windows go on coming: the key that prints is kept back', async () => {
    const { browser, printer, presses } = printing([PAGE], [PAGE]);
    const { ready } = browser;
    browser.ready = () => {
      browser.windows += 1;
      return ready();
    };
    await expect(printed(printer)).rejects.toThrow('took the keys that print it');
    expect(presses()).toBe(0);
    expect(printer.worn).toBeNull();
  });

  it.each([
    ['said so though it heard no key', { ...PAGE, after: 1_000, fileAfter: 3_000 }],
    ['may be the one Firefox writes', { ...PAGE, takes: 4_000 }],
  ])('is not asked for again where the page %s', async (_what, print) => {
    const { browser, printer, presses } = taken([print]);
    // Its file alone tells of the second.
    browser.silent = print.after === PAGE.after;
    expect(await printed(printer)).toBe('the page');
    expect(presses()).toBe(1);
    expect(printer.worn).toBeNull();
  });

  it.each([
    ['no window came', { window: false, unheard: true }],
    ['nobody can tell what the page heard', { window: true, unheard: false }],
  ])('is not asked for again where %s', async (_what, { window, unheard }) => {
    const { browser, printer, presses } = printing([], [PAGE]);
    browser.unheard = unheard;
    if (window) {
      browser.opens(100);
    }
    await expect(printed(printer)).rejects.toThrow('wrote no PDF within');
    expect(presses()).toBe(1);
    expect(printer.worn).toContain('ended without its file');
  });

  it('is none where the second keys are taken too: there is no third', async () => {
    const browser = new FakeBrowser();
    browser.unheard = true;
    let presses = 0;
    const printer = new PdfPrinter(
      browser,
      (sent) => {
        presses += 1;
        sent();
        // Just after the key went out, each time.
        browser.opens(20);
        return Promise.resolve();
      },
      browser,
    );
    await expect(printed(printer)).rejects.toThrow('took the keys that print it');
    expect(presses).toBe(2);
  });
});

describe('the prints of one browser, one after another (F252, the reviews of #116)', () => {
  it('prints one page at a time', async () => {
    const { browser, printer } = printing(
      [{ data: 'the first', after: 10, takes: 800 }],
      [{ data: 'the second', after: 10 }],
    );
    const [first, second] = await Promise.all([printed(printer), printed(printer)]);
    expect([first, second]).toEqual(['the first', 'the second']);
    expect(browser.log.indexOf('press 2')).toBeGreaterThan(browser.log.indexOf('read the first'));
  });

  it('never hands a print the file of one whose step ended before it began', async () => {
    const { browser, printer } = printing(
      [{ data: 'the first', after: 6_000 }],
      [{ data: 'the next', after: 10 }],
    );
    const grant = new InputGrant();
    const first = withInputGrant(grant, () => printer.print());
    first.catch(() => undefined);
    while (!browser.log.includes('press 1')) {
      await new Promise((resolve) => setImmediate(resolve));
    }
    expect(printer.worn).toContain('ended without its file');
    await grant.revoke();
    await expect(first).rejects.toThrow(/has ended/);
    expect(await printed(printer)).toBe('the next');
    expect(browser.log.indexOf('press 2')).toBeGreaterThan(
      browser.log.indexOf('file of the first'),
    );
    expect(printer.worn).toBeNull();
  });

  it('holds the next print for a file Firefox was still writing as the time ran out', async () => {
    const { printer } = printing(
      [{ data: 'a long page', after: 10, takes: 25_000 }],
      [{ data: 'the next', after: 10 }],
    );
    await expect(printed(printer)).rejects.toMatchObject({
      message: 'Firefox wrote no PDF within 18000 ms',
      sent: true,
    });
    expect(printer.worn).toContain('ended without its file');
    expect(await printed(printer)).toBe('the next');
    expect(printer.worn).toBeNull();
  });

  it('prints nothing for a step that ended before its print began, and the next print goes on', async () => {
    const { printer, presses } = printing([PAGE]);
    const ended = new InputGrant();
    await ended.revoke();
    await expect(withInputGrant(ended, () => printer.print())).rejects.toThrow(/has ended/);
    expect(presses()).toBe(0);
    expect(await printed(printer)).toBe('the page');
  });

  it('counts the wait for the print before it against its own time', async () => {
    const { browser, printer } = printing(
      [{ data: 'the first', after: 10, takes: 10_000 }],
      [{ data: 'the second', after: 10, takes: 10_000 }],
    );
    const first = printed(printer);
    let failedAt = 0;
    const second = printed(printer).catch((thrown: unknown) => {
      failedAt = browser.now();
      throw thrown;
    });
    second.catch(() => undefined);
    expect(await first).toBe('the first');
    await expect(second).rejects.toThrow('Firefox wrote no PDF within 18000 ms');
    expect(failedAt).toBeLessThanOrEqual(18_000 + 100);
  });

  it('says the browser is worn from the keys of a print on, not from its next look', async () => {
    const browser = new FakeBrowser();
    let seen: string | null = null;
    const printer: PdfPrinter = new PdfPrinter(
      browser,
      (sent) => {
        expect(printer.worn).toBeNull();
        sent();
        seen = printer.worn;
        browser.begins(PAGE);
        return Promise.resolve();
      },
      browser,
    );
    expect(await printed(printer)).toBe('the page');
    expect(seen).toContain('ended without its file');
    expect(printer.worn).toBeNull();
  });

  it('prints nothing more once a print never began, so that it cannot begin beside another', async () => {
    const { browser, printer, presses } = printing([]);
    await expect(printed(printer)).rejects.toMatchObject({
      message: 'Firefox wrote no PDF within 18000 ms',
      sent: true,
    });
    // It may still begin: a print asked for now waits its own time out.
    const asked = browser.now();
    await expect(printed(printer)).rejects.toMatchObject({
      message: expect.stringContaining('still running') as string,
      sent: false,
    });
    expect(browser.now() - asked).toBeLessThanOrEqual(18_000);
    expect(printer.worn).toContain('ended without its file');
    while (printer.worn?.includes('120000') !== true) {
      await new Promise((resolve) => setImmediate(resolve));
    }
    expect(browser.now()).toBeGreaterThanOrEqual(120_000);
    expect(printer.worn).toContain('made no file of a print within 120000 ms');
    await expect(printed(printer)).rejects.toBeInstanceOf(PrintUnavailable);
    expect(presses()).toBe(1);
  });

  it('holds the next print for a press that failed after its keys went out, and not for one before them', async () => {
    const browser = new FakeBrowser();
    let presses = 0;
    const printer = new PdfPrinter(
      browser,
      (sent) => {
        presses += 1;
        if (presses === 1) {
          return Promise.reject(new Error('no display'));
        }
        sent();
        browser.log.push(`press ${String(presses)}`);
        browser.begins({ data: `page ${String(presses)}`, after: presses === 2 ? 2_000 : 10 });
        return presses === 2 ? Promise.reject(new Error('flush refused')) : Promise.resolve();
      },
      browser,
    );
    await expect(printed(printer)).rejects.toThrow('no display');
    expect(printer.worn).toBeNull();
    await expect(printed(printer)).rejects.toThrow('flush refused');
    expect(await printed(printer)).toBe('page 3');
    expect(browser.log.indexOf('press 3')).toBeGreaterThan(browser.log.indexOf('file of page 2'));
  });

  it('presses nothing once the print ended, however late the device answers', async () => {
    const browser = new FakeBrowser();
    const { acts, device } = recording();
    let answer: () => void = () => undefined;
    let presses = 0;
    const printer = new PdfPrinter(
      browser,
      async (sent) => {
        presses += 1;
        if (presses === 1) {
          await new Promise<void>((resolve) => {
            answer = resolve;
          });
        }
        await pressPrint(new GatedInput(device), quick, () => {
          browser.begins(PAGE);
          return sent();
        });
      },
      browser,
    );
    // The step that asked is still running when its print gives up.
    const grant = new InputGrant();
    await expect(withInputGrant(grant, () => printer.print())).rejects.toThrow(
      'Firefox wrote no PDF within 18000 ms',
    );
    expect(grant.active).toBe(true);
    answer();
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(acts).toEqual([]);
    // Its keys never went out: the next one prints.
    expect(await printed(printer)).toBe('the page');
    expect(acts).toEqual(['down Control', 'down p', 'up p', 'up Control', 'flush']);
  });

  it('presses nothing where the print before left it too little time for a page', async () => {
    const { printer, presses } = printing([{ data: 'the first', after: 10, takes: 16_500 }]);
    const first = printed(printer);
    await expect(printed(printer)).rejects.toThrow(/still running/);
    expect(await first).toBe('the first');
    expect(presses()).toBe(1);
  });

  it('hands nothing over once the browser closes', async () => {
    const { browser, printer } = printing([PAGE]);
    const print = printed(printer);
    print.catch(() => undefined);
    printer.close();
    await expect(print).rejects.toThrow(/has ended/);
    await expect(printed(printer)).rejects.toThrow(/has ended/);
    expect(browser.log.filter((line) => line.startsWith('read'))).toEqual([]);
  });
});
