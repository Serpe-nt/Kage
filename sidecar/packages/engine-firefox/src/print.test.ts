import { mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import {
  GatedInput,
  InputGrant,
  InputRevoked,
  KeptHeads,
  PrintUnavailable,
  silentLog,
  withInputGrant,
  type InputDevice,
} from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import {
  FirefoxContext,
  PdfPrinter,
  pressPrint,
  type FirefoxContextParts,
  type PrintFiles,
} from './context.js';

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

/**
 * The one file the profile prints into, as the browser writes it: a
 * print's file appears that many looks after its keys, the first look
 * sees it still growing, and it is complete at the next. Its clock moves
 * by the looks, not by the time the test takes.
 */
function printedFiles(): {
  files: PrintFiles;
  log: string[];
  write: (data: string, afterLooks: number) => void;
} {
  const log: string[] = [];
  let clock = 0;
  let file: { data: string; complete: boolean } | null = null;
  let pending: { data: string; looks: number }[] = [];
  return {
    log,
    write: (data, afterLooks) => {
      pending.push({ data, looks: afterLooks });
    },
    files: {
      size: (path) => {
        expect(path).toBe('/profile/print/page.pdf');
        if (file !== null && !file.complete) {
          file.complete = true;
          return Promise.resolve(file.data.length - 1);
        }
        return Promise.resolve(file === null ? -1 : file.data.length);
      },
      read: () => {
        log.push(`read ${file?.data ?? 'nothing'}`);
        return Promise.resolve(Buffer.from(file?.data ?? ''));
      },
      remove: () => {
        if (file !== null) {
          log.push(`remove ${file.data}`);
        }
        file = null;
        return Promise.resolve();
      },
      now: () => clock,
      wait: (ms) => {
        clock += ms;
        // The browser writes a print's file once its looks went by.
        pending = pending.filter((print) => {
          print.looks -= 1;
          if (print.looks > 0) {
            return true;
          }
          log.push(`written ${print.data}`);
          file = { data: print.data, complete: false };
          return false;
        });
        return new Promise((resolve) => setTimeout(resolve, 1));
      },
    },
  };
}

/** A print of a step whose grant is active. */
const printed = (printer: PdfPrinter) => withInputGrant(new InputGrant(), () => printer.print());

/** Waits until `log` holds `entry`. */
async function until(log: readonly string[], entry: string): Promise<void> {
  while (!log.includes(entry)) {
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
}

describe('printing a Firefox page to its file (F252, the review of #116)', () => {
  it('prints one page at a time: the next print waits for the one under way and takes only its own file', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        log.push(`press ${String(presses)}`);
        write(presses === 1 ? 'the first page' : 'the second page', presses === 1 ? 4 : 1);
        return Promise.resolve();
      },
      files,
    );
    const first = printed(printer);
    const second = printed(printer);
    expect((await first).toString()).toBe('the first page');
    expect((await second).toString()).toBe('the second page');
    expect(log).toEqual([
      'press 1',
      'written the first page',
      'read the first page',
      'remove the first page',
      'press 2',
      'written the second page',
      'read the second page',
      'remove the second page',
    ]);
  });

  it('never hands a print the file of one whose step ended, however late that file comes', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        log.push(`press ${String(presses)}`);
        // The first page is long: the browser writes it 30 looks (6 s) on.
        write(presses === 1 ? 'the first page' : 'the next page', presses === 1 ? 30 : 1);
        return Promise.resolve();
      },
      files,
    );
    const grant = new InputGrant();
    const first = withInputGrant(grant, () => printer.print());
    first.catch(() => undefined);
    await until(log, 'press 1');
    // The step's time runs out while the browser still prints its page.
    await grant.revoke();
    await expect(first).rejects.toThrow(/has ended/);
    // A print asked for now waits: the file is the first's until it came.
    expect((await printed(printer)).toString()).toBe('the next page');
    expect(log).toEqual([
      'press 1',
      'written the first page',
      'remove the first page',
      'press 2',
      'written the next page',
      'read the next page',
      'remove the next page',
    ]);
  });

  it('prints nothing for a step that ended before its print began, and the next print goes on', async () => {
    const { files, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        write('a page', 1);
        return Promise.resolve();
      },
      files,
    );
    const ended = new InputGrant();
    await ended.revoke();
    await expect(withInputGrant(ended, () => printer.print())).rejects.toThrow(/has ended/);
    expect(presses).toBe(0);
    expect((await printed(printer)).toString()).toBe('a page');
  });

  it('counts the wait for the print before it against its own time, and fails within it', async () => {
    const { files, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        // Each page takes the browser 50 looks, 10 s.
        write(presses === 1 ? 'the first page' : 'the second page', 50);
        return Promise.resolve();
      },
      files,
    );
    const first = printed(printer);
    let failedAt = 0;
    const second = printed(printer).catch((thrown: unknown) => {
      failedAt = files.now();
      throw thrown;
    });
    second.catch(() => undefined);
    expect((await first).toString()).toBe('the first page');
    // Asked at once, it waited 10 s for the first: 18 s are over before
    // its own page could be written, and it says so then, not later.
    await expect(second).rejects.toThrow('Firefox wrote no PDF within 18000 ms');
    expect(failedAt).toBeLessThanOrEqual(18_000 + 200);
  });

  it('never hands a print a file that came after the one asking for it gave up, 21 s from its keys (the second review of #116)', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        log.push(`press ${String(presses)}`);
        write(presses === 1 ? 'the first page' : 'the next page', presses === 1 ? 105 : 1);
        return Promise.resolve();
      },
      files,
    );
    expect(printer.worn).toBeNull();
    await expect(printed(printer)).rejects.toThrow('Firefox wrote no PDF within 18000 ms');
    // Until that file came the browser is to be replaced before its next
    // operation, not only once it is lost (the third review of #116).
    expect(printer.worn).toContain('ended without its file');
    expect(printer.lost).toBeNull();
    // Asked 3 s before that file comes, the next print waits for it and
    // prints its own page.
    expect((await printed(printer)).toString()).toBe('the next page');
    // The file came within the same operation: nothing to replace.
    expect(printer.worn).toBeNull();
    expect(files.now()).toBeGreaterThan(21_000);
    expect(log).toEqual([
      'press 1',
      'written the first page',
      'remove the first page',
      'press 2',
      'written the next page',
      'read the next page',
      'remove the next page',
    ]);
    expect(printer.lost).toBeNull();
  });

  it('says the browser is worn from the keys of a print on, not from its next look at the file (the fourth review of #116)', async () => {
    const { files, write } = printedFiles();
    let pressed: () => void = () => undefined;
    let seen: string | null = null;
    const printer: PdfPrinter = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        expect(printer.worn).toBeNull();
        sent();
        // The step may be over now, and its operation with it.
        seen = printer.worn;
        pressed();
        write('a page', 1);
        return Promise.resolve();
      },
      files,
    );
    const keys = new Promise<void>((resolve) => (pressed = resolve));
    const print = printed(printer);
    await keys;
    expect(seen).toContain('ended without its file');
    // Taken by the print that asked for it, it wore nothing.
    expect((await print).toString()).toBe('a page');
    expect(printer.worn).toBeNull();
  });

  it('prints nothing more once a file never came, so that it cannot come as another print’s (the second review of #116)', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        return Promise.resolve();
      },
      files,
    );
    await expect(printed(printer)).rejects.toMatchObject({
      name: 'EngineError',
      message: 'Firefox wrote no PDF within 18000 ms',
      sent: true,
    });
    // The file may still come: a print asked for now waits its own time out.
    const asked = files.now();
    await expect(printed(printer)).rejects.toMatchObject({
      message: expect.stringContaining('still running') as string,
      sent: false,
    });
    expect(files.now() - asked).toBeGreaterThanOrEqual(15_000);
    expect(files.now() - asked).toBeLessThanOrEqual(18_000);
    expect(printer.lost).toBeNull();
    expect(printer.worn).toContain('ended without its file');
    while (printer.lost === null) {
      await new Promise((resolve) => setTimeout(resolve, 2));
    }
    expect(files.now()).toBeGreaterThanOrEqual(120_000);
    expect(printer.lost).toContain('wrote no file for a print within 120000 ms');
    expect(printer.worn).toBe(printer.lost);
    // Written after all, it is nobody's: no print is asked for any more.
    write('the first page', 1);
    await files.wait(200);
    await expect(printed(printer)).rejects.toBeInstanceOf(PrintUnavailable);
    expect(presses).toBe(1);
    expect(log).toEqual(['written the first page']);
  });

  it('holds the file for a press that failed after its keys went out, and not for one before them (the second review of #116)', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        presses += 1;
        if (presses === 1) {
          // Refused before the key that prints: no file is to come.
          return Promise.reject(new Error('no display'));
        }
        sent();
        log.push(`press ${String(presses)}`);
        write(presses === 2 ? 'the refused page' : 'the next page', presses === 2 ? 10 : 1);
        return presses === 2 ? Promise.reject(new Error('flush refused')) : Promise.resolve();
      },
      files,
    );
    await expect(printed(printer)).rejects.toThrow('no display');
    await expect(printed(printer)).rejects.toThrow('flush refused');
    expect((await printed(printer)).toString()).toBe('the next page');
    expect(log).toEqual([
      'press 2',
      'written the refused page',
      'remove the refused page',
      'press 3',
      'written the next page',
      'read the next page',
      'remove the next page',
    ]);
  });

  it('presses nothing once the print ended, however late the device answers (the second review of #116)', async () => {
    const { files, write } = printedFiles();
    const { acts, device } = recording();
    let presses = 0;
    let answer: () => void = () => undefined;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      async (sent) => {
        presses += 1;
        if (presses === 1) {
          await new Promise<void>((resolve) => {
            answer = resolve;
          });
        } else {
          write('a page', 1);
        }
        await pressPrint(new GatedInput(device), quick, sent);
      },
      files,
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
    // Its keys never went out: the file is free.
    expect((await printed(printer)).toString()).toBe('a page');
    expect(acts).toEqual(['down Control', 'down p', 'up p', 'up Control', 'flush']);
  });

  it('presses nothing where the print before left it too little time for a page', async () => {
    const { files, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        // 16 s: the print behind it has less than 2 s left then.
        write('the first page', 80);
        return Promise.resolve();
      },
      files,
    );
    const first = printed(printer);
    await expect(printed(printer)).rejects.toThrow(/still running/);
    expect((await first).toString()).toBe('the first page');
    expect(presses).toBe(1);
  });

  // Nothing ties a file to the keys that asked for it. Both cases say what
  // the printer does today with a file of the page's own `window.print()`,
  // not what it should do.
  it('TODAY takes a file the page printed itself during a print for the one asked for (the third review of #116)', async () => {
    const { files, log, write } = printedFiles();
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        write('the page’s own print', 1);
        write('the page asked for', 10);
        return Promise.resolve();
      },
      files,
    );
    expect((await printed(printer)).toString()).toBe('the page’s own print');
    // The one asked for comes later, where the next print would read it.
    for (let look = 0; look < 10; look += 1) {
      await files.wait(200);
    }
    expect(log.at(-1)).toBe('written the page asked for');
    expect(printer.worn).toBeNull();
  });

  it('TODAY frees the file at one the page printed itself while a print’s own is still to come (the third review of #116)', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        presses += 1;
        if (presses === 1) {
          // After the print gave up (18 s): the page's own at 19 s, the one
          // asked for at 21 s, as the next print waits for its file.
          write('the page’s own print', 95);
          write('the first page', 105);
        } else {
          write('the next page', 30);
        }
        return Promise.resolve();
      },
      files,
    );
    await expect(printed(printer)).rejects.toThrow('Firefox wrote no PDF within 18000 ms');
    expect((await printed(printer)).toString()).toBe('the first page');
    expect(log.slice(0, 2)).toEqual([
      'written the page’s own print',
      'remove the page’s own print',
    ]);
  });

  it('lets go of the profile’s file when the context closes: it is the next browser’s', async () => {
    const { files, log, write } = printedFiles();
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      (sent) => {
        sent();
        log.push('press');
        return Promise.resolve();
      },
      files,
    );
    const grant = new InputGrant();
    const given = withInputGrant(grant, () => printer.print());
    given.catch(() => undefined);
    await until(log, 'press');
    await grant.revoke();
    await expect(given).rejects.toThrow(/has ended/);
    printer.close();
    // The next browser prints into the same file of the profile.
    write('the next browser’s page', 2);
    for (let look = 0; look < 10; look += 1) {
      await files.wait(200);
      await files.size('/profile/print/page.pdf');
    }
    expect(log).toEqual(['press', 'written the next browser’s page']);
    await expect(printed(printer)).rejects.toThrow(/has ended/);
  });
});

describe('a Firefox context that closes (the third review of #116)', () => {
  it('leaves no printed page in the profile, removed once the browser is gone', async () => {
    const profile = await mkdtemp(path.join(tmpdir(), 'kage-left-print-'));
    try {
      const pdfPath = path.join(profile, 'page.pdf');
      const seen: string[][] = [];
      const page = { on: () => undefined };
      const context = new FirefoxContext({
        context: {
          on: () => undefined,
          pages: () => [page],
          close: async () => {
            // The browser writes a print it still had as it goes.
            await writeFile(pdfPath, '%PDF');
          },
        },
        page,
        keptHeads: KeptHeads.parse(null),
        keptHeadsPath: path.join(profile, 'heads.json'),
        cacheEntries: path.join(profile, 'entries'),
        browserVersion: '156.0.1',
        applied: {},
        personaSeed: '00'.repeat(32),
        display: ':0',
        pdfPath,
        selftestPages: [],
        log: silentLog,
        release: async () => {
          seen.push(await readdir(profile));
        },
      } as unknown as FirefoxContextParts);
      await context.close();
      expect(seen).toEqual([['heads.json']]);
    } finally {
      await rm(profile, { recursive: true, force: true });
    }
  });
});
