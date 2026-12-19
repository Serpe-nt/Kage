import {
  GatedInput,
  InputGrant,
  InputRevoked,
  withInputGrant,
  type InputDevice,
} from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import { PdfPrinter, pressPrint, type PrintFiles } from './context.js';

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

/** The next print that finds the file free: one asked for while the print before keeps it fails. */
async function nextFree(printer: PdfPrinter): Promise<Buffer> {
  for (let tries = 0; tries < 500; tries += 1) {
    try {
      return await printed(printer);
    } catch (thrown) {
      if (!(thrown instanceof Error) || !thrown.message.includes('still running')) {
        throw thrown;
      }
      await new Promise((resolve) => setTimeout(resolve, 2));
    }
  }
  throw new Error('the file was never free');
}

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
      () => {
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
      () => {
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
    // A print asked for now fails at once: the file is the first's until it came.
    await expect(printed(printer)).rejects.toThrow(/still running/);
    expect((await nextFree(printer)).toString()).toBe('the next page');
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
      () => {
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
      () => {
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

  it('fails a print whose file never came, keeps the file until the browser’s time for it is over, and lets the next one print', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      () => {
        presses += 1;
        if (presses === 2) {
          write('a page', 1);
        }
        return Promise.resolve();
      },
      files,
      600,
      1000,
    );
    await expect(printed(printer)).rejects.toThrow('Firefox wrote no PDF within 600 ms');
    await expect(printed(printer)).rejects.toThrow(/still running/);
    expect((await nextFree(printer)).toString()).toBe('a page');
    expect(log).toEqual(['written a page', 'read a page', 'remove a page']);
  });

  it('ends a print whose keys never reach the browser within its time', async () => {
    const { files, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      () => {
        presses += 1;
        if (presses === 1) {
          return new Promise<void>(() => undefined);
        }
        write('a page', 1);
        return Promise.resolve();
      },
      files,
      600,
      1000,
    );
    await expect(printed(printer)).rejects.toThrow('Firefox wrote no PDF within 600 ms');
    expect((await nextFree(printer)).toString()).toBe('a page');
  });
});
