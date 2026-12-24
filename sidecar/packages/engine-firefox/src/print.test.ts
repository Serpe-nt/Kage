import {
  GatedInput,
  InputGrant,
  InputRevoked,
  PrintUnavailable,
  withInputGrant,
  type InputDevice,
} from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import {
  PdfPrinter,
  ignoredPdfOptions,
  pressPrint,
  type PrintClock,
  type PrintPress,
} from './pdf-printer.js';
import type { BrowserPrints, PrintEvent, PrintedFile } from './print-watch.js';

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
  /** After how many milliseconds it begins; its `beforeprint` is told and its file comes then. */
  readonly after: number;
  /** For how long Firefox writes it. */
  readonly takes?: number;
  /** Whose it is: the open page's unless said. `unheard`: a document nobody listened to. */
  readonly of?: 'frame' | 'unheard';
  readonly inKey?: boolean;
  /** Told, but Firefox gives it up: no file comes, or one that is not whole. */
  readonly given?: 'up' | 'half';
  /** How much later than its `beforeprint` its file comes. */
  readonly fileAfter?: number;
  /** Its page answers before the file is there: the print loads images of its own (F345). */
  readonly loads?: boolean;
  /** Its file was gone before it could be opened. */
  readonly missed?: boolean;
}

/**
 * A browser that prints, on a clock that moves by the waits, not by the time
 * the test takes. A page that began to print answers only once the print's
 * file is there.
 */
class FakeBrowser implements BrowserPrints, PrintClock {
  readonly log: string[] = [];
  readonly heard: number[] = [];
  deaf = false;
  strangers = false;
  lapsed = false;
  rewrote = false;
  hidden = false;
  private clock = 0;
  private due: { at: number; run: () => void }[] = [];
  private count = 0;
  private unheard = false;
  private held: (PrintedFile | null)[] | null = null;
  private events: PrintEvent[] = [];
  private answersAt = 0;
  gone = false;

  now = () => this.clock;
  date = () => 1_000_000 + this.clock;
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

  begins(print: Printing): void {
    this.later(print.after, () => {
      if (print.of !== 'unheard') {
        this.heard.push(this.date());
      } else {
        this.unheard = true;
      }
      if (print.of === undefined) {
        this.events.push({ at: this.date(), inKey: print.inKey ?? false });
      }
      const fileAfter = print.fileAfter ?? 0;
      if (print.loads !== true) {
        this.answersAt = Math.max(this.answersAt, this.clock + fileAfter);
      }
      if (print.given === 'up') {
        return;
      }
      this.later(fileAfter, () => {
        this.count += 1;
        const done = this.clock + (print.takes ?? 0);
        this.log.push(`file of ${print.data}`);
        this.held?.push(
          print.missed === true
            ? null
            : {
                done: () => this.clock >= done,
                read: () => {
                  this.log.push(`read ${print.data}`);
                  return Promise.resolve(
                    Buffer.from(`${print.data}${print.given === 'half' ? '' : '%%EOF\n'}`),
                  );
                },
              },
        );
      });
    });
  }

  arm = () => {
    this.log.push('arm');
    // As a document is asked that dropped its listeners.
    this.lapsed ||= this.unheard;
    return Promise.resolve(true);
  };
  files = () => this.count;
  follow = () => {
    this.held = [];
  };
  followed = () => this.held ?? [];
  leave = () => {
    this.held = null;
    return Promise.resolve();
  };
  own = async () => {
    while (this.clock < this.answersAt) {
      await new Promise((resolve) => setImmediate(resolve));
    }
    if (this.gone) {
      throw new Error('the page went');
    }
    return this.events;
  };
}

/** A printer whose nth keys make the browser begin the nth prints. */
function printing(...keys: readonly (readonly Printing[])[]) {
  const browser = new FakeBrowser();
  let presses = 0;
  const press: PrintPress = (sent) => {
    sent();
    presses += 1;
    browser.log.push(`press ${String(presses)}`);
    for (const print of keys[presses - 1] ?? []) {
      browser.begins(print);
    }
    return Promise.resolve();
  };
  return { browser, printer: new PdfPrinter(browser, press, browser), presses: () => presses };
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

describe('whose print a PDF is (F262)', () => {
  it('is the file that came with the open page’s own print, read once Firefox is done with it', async () => {
    const { browser, printer } = printing([{ ...PAGE, fileAfter: 150, takes: 3_000 }]);
    expect(await printed(printer)).toBe('the page');
    expect(browser.now()).toBeGreaterThanOrEqual(3_160);
    expect(printer.worn).toBeNull();
    expect(browser.log).toEqual(['arm', 'press 1', 'file of the page', 'read the page']);
  });

  it('waits for the file of a print that was told of before its own keys go out', async () => {
    const { browser, printer } = printing([PAGE]);
    browser.begins({ data: 'the page before', after: 0, fileAfter: 6_000, takes: 60_000 });
    await browser.wait(50);
    expect(await printed(printer)).toBe('the page');
    expect(browser.log.slice(0, 3)).toEqual(['arm', 'file of the page before', 'press 1']);
    expect(printer.worn).toBeNull();
  });

  it('presses nothing, and prints nothing more, where such a file does not come', async () => {
    const { browser, printer, presses } = printing([PAGE]);
    browser.begins({ data: 'the page before', after: 0, fileAfter: 60_000 });
    await browser.wait(50);
    await expect(printed(printer)).rejects.toMatchObject({
      name: 'EngineError',
      message: expect.stringContaining('has not come to its file') as string,
      sent: false,
    });
    expect(browser.now()).toBeLessThanOrEqual(50 + 18_000);
    expect(presses()).toBe(0);
    expect(printer.worn).toBe(printer.lost);
    await expect(printed(printer)).rejects.toBeInstanceOf(PrintUnavailable);
    expect(presses()).toBe(0);
  });

  it('waits 2 s and no longer where a file is there that no document told of', async () => {
    const { browser, printer, presses } = printing([PAGE]);
    browser.begins({ data: 'the page before', after: 0, of: 'unheard' });
    await browser.wait(50);
    await expect(printed(printer)).rejects.toMatchObject({
      message: expect.stringContaining('nobody heard it') as string,
      sent: false,
    });
    expect(browser.now()).toBeLessThan(2_500);
    expect(presses()).toBe(0);
    expect(printer.worn).toBe(printer.lost);
  });

  it('prints where a document tells of its print only after the file was seen', async () => {
    const { browser, printer } = printing([PAGE]);
    browser.begins({ data: 'the page before', after: 0, of: 'unheard' });
    await browser.wait(50);
    // Its word comes a second late, for the file that is there.
    browser.begins({ data: 'the page before', after: 975, of: 'frame', given: 'up' });
    expect(await printed(printer)).toBe('the page');
  });

  it('presses no p where the page prints itself as Control goes down', async () => {
    const browser = new FakeBrowser();
    const printer = new PdfPrinter(
      browser,
      async (sent) => {
        browser.begins({ data: 'its own', after: 10, fileAfter: 500 });
        await browser.wait(60);
        sent();
        browser.log.push('p');
      },
      browser,
    );
    await expect(printed(printer)).rejects.toThrow(/printed itself as the keys were about to go/);
    expect(browser.log).not.toContain('p');
    expect(printer.worn).toBeNull();
  });

  const refused: Readonly<Record<string, readonly Printing[]>> = {
    'another page’s print lands beside it': [
      { data: 'another page', after: 5, of: 'frame' },
      { ...PAGE, after: 15 },
    ],
    'a print nobody heard of lands beside it': [
      { data: 'another page', after: 5, of: 'unheard' },
      { ...PAGE, after: 15 },
    ],
    'a frame prints and the page’s own print dies': [
      { ...PAGE, given: 'up' },
      { data: 'the frame', after: 12, of: 'frame' },
    ],
    'another page prints while the page’s own print waits for its images': [
      { ...PAGE, loads: true, fileAfter: 3_000 },
      { data: 'another page', after: 500, of: 'frame', fileAfter: 100 },
    ],
    'one nobody heard of lands while the page’s own print waits for its images': [
      { ...PAGE, loads: true, fileAfter: 3_000 },
      { data: 'another page', after: 500, of: 'unheard' },
    ],
    'the page prints itself while its print waits for its images': [
      { ...PAGE, loads: true, fileAfter: 3_000 },
      { data: 'its own', after: 500, fileAfter: 100 },
    ],
    'the page’s own print dies and an unheard one lands': [
      { ...PAGE, given: 'up', fileAfter: 400 },
      { data: 'another page', after: 200, of: 'unheard' },
      { data: 'another page', after: 210, of: 'unheard' },
    ],
    'the page prints itself twice': [PAGE, { data: 'its own', after: 12 }],
    'only a frame prints': [{ data: 'the frame', after: 12, of: 'frame' }],
    'the page prints itself as it handles the key': [{ ...PAGE, data: 'its own', inKey: true }],
    'the file went before it could be opened': [{ ...PAGE, missed: true }],
  };
  it.each(Object.entries(refused))('is nobody’s where %s', async (_what, prints) => {
    const { browser, printer, presses } = printing(prints);
    await expect(printed(printer)).rejects.toMatchObject({
      name: 'EngineError',
      message: expect.stringContaining('is not certain, so none is taken') as string,
      sent: true,
    });
    expect(browser.log.filter((line) => line.startsWith('read'))).toEqual([]);
    // The browser is to be replaced, and prints nothing more until then.
    expect(printer.worn).toContain('is not certain');
    await expect(printed(printer)).rejects.toBeInstanceOf(PrintUnavailable);
    expect(presses()).toBe(1);
  });

  it.each([0, 500, 3_000])(
    'is the page’s where its print loads an image for %d ms (F345)',
    async (fileAfter) => {
      const { browser, printer } = printing([{ ...PAGE, loads: true, fileAfter, takes: 100 }]);
      expect(await printed(printer)).toBe('the page');
      expect(browser.now()).toBeGreaterThanOrEqual(fileAfter);
      expect(printer.worn).toBeNull();
    },
  );

  it('is none within its time where its image never answers, and the browser is replaced (F345)', async () => {
    const { browser, printer, presses } = printing([{ ...PAGE, loads: true, given: 'up' }]);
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

  it.each([
    ['as the wait begins', 2],
    ['once the file is there', 3],
  ])(
    'is nobody’s where a tab does not answer while the print waits for its images, %s (F345)',
    async (_when, silent) => {
      const { browser, printer } = printing([{ ...PAGE, loads: true, fileAfter: 500 }]);
      let nth = 0;
      browser.arm = () => {
        nth += 1;
        return Promise.resolve(nth !== silent);
      };
      await expect(printed(printer)).rejects.toThrow(/a tab did not answer.*is not certain/);
      expect(printer.worn).toContain('is not certain');
    },
  );

  it('is nobody’s where a tab is there that cannot be asked, while the print waits for its images (F345)', async () => {
    const { browser, printer } = printing([{ ...PAGE, loads: true, fileAfter: 500 }]);
    browser.hidden = true;
    await expect(printed(printer)).rejects.toThrow(/a tab did not answer.*is not certain/);
  });

  it('is nobody’s where the page’s print waits for its images, and one nobody heard of before the keys may still do so (F345)', async () => {
    const { browser, printer } = printing([{ ...PAGE, loads: true, fileAfter: 8_000 }]);
    browser.begins({
      data: 'a receipt',
      after: 0,
      of: 'unheard',
      loads: true,
      fileAfter: 4_000,
    });
    await browser.wait(50);
    await expect(printed(printer)).rejects.toThrow(/may have printed unheard.*is not certain/);
    // A page whose own print has its file at once is not held to it.
    const at = printing([PAGE]);
    at.browser.begins({
      data: 'a receipt',
      after: 0,
      of: 'unheard',
      loads: true,
      fileAfter: 4_000,
    });
    await at.browser.wait(50);
    expect(await printed(at.printer)).toBe('the page');
  });

  it.each([true, false])(
    'says that another browser would do no better only where the page itself wrote itself anew: %s (F405)',
    async (rewrote) => {
      const { browser, printer } = printing([{ ...PAGE, loads: true, fileAfter: 500 }]);
      Object.assign(browser, { lapsed: true, rewrote });
      const refused = expect(printed(printer)).rejects;
      await refused.toMatchObject({
        sent: true,
        began: rewrote,
        message: expect.stringContaining(
          rewrote ? 'wrote itself anew' : 'another document may have printed unheard',
        ) as string,
      });
      // Whose file comes is no surer for the next page.
      expect(printer.worn).toContain('is not certain');
    },
  );

  it('waits for the print before it no longer than for images (F345)', async () => {
    const { browser, printer, presses } = printing([{ ...PAGE, loads: true, given: 'up' }]);
    const within = (ms: number) => withInputGrant(new InputGrant(), () => printer.print(ms));
    await expect(within(4_000)).rejects.toMatchObject({ sent: true });
    const began = browser.now();
    await expect(within(3_000)).rejects.toThrow('the print before it is still running');
    expect(browser.now() - began).toBeLessThanOrEqual(3_100);
    expect(presses()).toBe(1);
  });

  it('waits for the images of a print no longer than it is told, and then says nothing of another browser (F345)', async () => {
    const { browser, printer } = printing([{ ...PAGE, loads: true, given: 'up' }]);
    await expect(
      withInputGrant(new InputGrant(), () => printer.print(4_000)),
    ).rejects.toMatchObject({ sent: true, began: false });
    expect(browser.now()).toBeLessThanOrEqual(4_200);
    expect(printer.worn).toContain('ended without its file');
  });

  it.each(['lapsed', 'hidden', 'silent'] as const)(
    'leaves the browser one to replace after a file that may be another print’s, seen as %s (F345)',
    async (how) => {
      // The page's print is over without its file, and a file comes then.
      const { browser, printer } = printing([{ ...PAGE, loads: true, fileAfter: 6_000 }]);
      await expect(
        withInputGrant(new InputGrant(), () => printer.print(4_000)),
      ).rejects.toMatchObject({ sent: true });
      if (how === 'silent') {
        browser.arm = () => Promise.resolve(false);
      } else {
        Object.assign(browser, { [how]: true });
      }
      await browser.wait(10_000);
      expect(printer.worn).toContain('ended without its file');
      // The same file, where every document was heard, ends the wait.
      const clean = printing([{ ...PAGE, loads: true, fileAfter: 6_000 }]);
      await expect(
        withInputGrant(new InputGrant(), () => clean.printer.print(4_000)),
      ).rejects.toMatchObject({ sent: true });
      await clean.browser.wait(10_000);
      expect(clean.printer.worn).toBeNull();
    },
  );

  it('is nobody’s where the page goes as it is printed', async () => {
    const { browser, printer } = printing([PAGE]);
    browser.gone = true;
    await expect(printed(printer)).rejects.toThrow(/the page went as it was printed/);
    expect(printer.worn).toContain('is not certain');
  });

  it.each([
    ['before the keys', 0],
    ['as they go out', 1],
  ])('is nobody’s where a frame may print unheard, seen %s', async (_when, pressed) => {
    const { browser, printer, presses } = printing([PAGE]);
    browser.deaf = pressed === 0;
    browser.follow = () => {
      browser.deaf = true;
    };
    await expect(printed(printer)).rejects.toThrow(/may have printed unheard.*is not certain/);
    expect(presses()).toBe(pressed);
    expect(printer.worn).toContain('is not certain');
  });

  it.each([
    ['before the keys', 0, 'arm'],
    ['as they are about to go out', 0, 'files'],
    ['as they go out', 1, 'follow'],
  ] as const)(
    'is nobody’s where a tab nobody asked for came, seen %s',
    async (when, pressed, at) => {
      const { browser, printer, presses } = printing([PAGE]);
      const was = browser[at] as () => never;
      let nth = 0;
      Object.assign(browser, {
        [at]: () => {
          // The last look at the files before the keys is the second.
          nth += 1;
          browser.strangers ||= at !== 'files' || nth > 1;
          return was.call(browser);
        },
      });
      await expect(printed(printer)).rejects.toThrow(/a tab nobody asked for.*is not certain/);
      expect(presses(), when).toBe(pressed);
      expect(printer.worn).toContain('is not certain');
    },
  );

  it('is no PDF where Firefox gave the print up', async () => {
    const { printer } = printing([{ ...PAGE, given: 'half' }], [PAGE]);
    await expect(printed(printer)).rejects.toMatchObject({
      message: 'Firefox gave the print up',
      sent: true,
    });
    // Whose it was is certain: the next one prints.
    expect(printer.worn).toBeNull();
    expect(await printed(printer)).toBe('the page');
  });

  // The limit the owner accepted: the same page, in the same tab, as it
  // showed itself to its own print.
  it('is the page’s own `window.print()` where the page kept the keys from the browser', async () => {
    const { printer } = printing([{ data: 'its own', after: 11 }]);
    expect(await printed(printer)).toBe('its own');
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

  it('goes on after a print whose file Firefox was still writing as its time ran out: that file is known', async () => {
    const { printer } = printing(
      [{ data: 'a long page', after: 10, takes: 60_000 }],
      [{ data: 'the next', after: 10 }],
    );
    await expect(printed(printer)).rejects.toMatchObject({
      message: 'Firefox wrote no PDF within 18000 ms',
      sent: true,
    });
    expect(printer.worn).toBeNull();
    expect(await printed(printer)).toBe('the next');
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
    expect(printer.lost).toBeNull();
    expect(printer.worn).toContain('ended without its file');
    while (printer.lost === null) {
      await new Promise((resolve) => setImmediate(resolve));
    }
    expect(browser.now()).toBeGreaterThanOrEqual(120_000);
    expect(printer.lost).toContain('made no file of a print within 120000 ms');
    expect(printer.worn).toBe(printer.lost);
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
          sent();
          browser.begins(PAGE);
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
