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
 * print's file appears a little after its keys, the first look sees it
 * still growing, and it is complete at the next.
 */
function printedFiles(): {
  files: PrintFiles;
  log: string[];
  write: (data: string, afterLooks: number) => void;
} {
  const log: string[] = [];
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
      wait: () => {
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

describe('printing a Firefox page to its file (F252)', () => {
  it('prints one page at a time: a print whose step ended hands nothing over, and the next takes only its own file', async () => {
    const { files, log, write } = printedFiles();
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      () => {
        presses += 1;
        log.push(`press ${String(presses)}`);
        // The first page is long: the browser writes it after a few looks.
        write(presses === 1 ? 'the first page' : 'the second page', presses === 1 ? 4 : 1);
        return Promise.resolve();
      },
      files,
      5000,
    );
    const first = new InputGrant();
    const firstPrint = withInputGrant(first, () => printer.print());
    firstPrint.catch(() => undefined);
    // The step's time runs out while the browser still prints its page,
    // and the next request asks for a PDF of another.
    await new Promise((resolve) => setTimeout(resolve, 2));
    await first.revoke();
    const secondPrint = withInputGrant(new InputGrant(), () => printer.print());
    await expect(firstPrint).rejects.toThrow(/has ended/);
    expect((await secondPrint).toString()).toBe('the second page');
    // The second print began only once the first's file was read and gone.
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
      5000,
    );
    const ended = new InputGrant();
    await ended.revoke();
    await expect(withInputGrant(ended, () => printer.print())).rejects.toThrow(/has ended/);
    expect(presses).toBe(0);
    expect((await withInputGrant(new InputGrant(), () => printer.print())).toString()).toBe(
      'a page',
    );
  });

  it('waits only a while for the file of a print whose step ended, so the next print is not kept past its time', async () => {
    const { files, write } = printedFiles();
    let looks = 0;
    let presses = 0;
    const printer = new PdfPrinter(
      '/profile/print/page.pdf',
      () => {
        presses += 1;
        // The first print's file never comes.
        if (presses === 2) {
          write('the second page', 1);
        }
        return Promise.resolve();
      },
      {
        ...files,
        wait: (ms) => {
          looks += 1;
          return files.wait(ms);
        },
      },
      20_000,
      600,
    );
    const first = new InputGrant();
    const firstPrint = withInputGrant(first, () => printer.print());
    firstPrint.catch(() => undefined);
    await new Promise((resolve) => setTimeout(resolve, 5));
    await first.revoke();
    const before = looks;
    const second = withInputGrant(new InputGrant(), () => printer.print());
    await expect(firstPrint).rejects.toThrow(/has ended/);
    // A few looks more, not the 100 of its whole time.
    expect(looks - before).toBeLessThanOrEqual(600 / 200 + 1);
    expect((await second).toString()).toBe('the second page');
  });

  it('fails a print whose file never came, removes what is there, and lets the next one print', async () => {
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
    );
    await expect(withInputGrant(new InputGrant(), () => printer.print())).rejects.toThrow(
      'Firefox wrote no PDF within 600 ms',
    );
    expect((await withInputGrant(new InputGrant(), () => printer.print())).toString()).toBe(
      'a page',
    );
    expect(log).toEqual(['written a page', 'read a page', 'remove a page']);
  });
});
