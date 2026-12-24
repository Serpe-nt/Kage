import { randomBytes } from 'node:crypto';
import { existsSync, readdirSync, statSync } from 'node:fs';
import { mkdir, readdir, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { EngineLog } from '@kage/engine-core';

const PREFIX = 'kage-print-';

/**
 * The file a print ends in that the browser was told of, in its print
 * directory: every `window.print()` of a page or a frame. Nobody reads it.
 */
export const PRINTED_FILE = 'page.pdf';

/**
 * The files a print of the browser's own shortcut ends in, which only Kage
 * presses (F445), one for each tab: the pinned browser puts this name in the
 * other's place (ADR 0021, `scripts/patch-camoufox-juggler.mjs`).
 */
export const KEYS_FILE = /^keys-\d+\.pdf$/;

/** The file Firefox writes a print into until it is complete. */
export const PRINT_FILE = /^[0-9A-Z]{6}\.tmp$/;

/**
 * How much a browser's print directory may hold before the browser is one
 * to replace: a page that prints in a loop fills it, and in the image it is
 * memory (a tmpfs). Firefox's own largest file for one page of pictures was
 * some 240 MB.
 */
export const PRINT_DIR_LIMIT_BYTES = 256 * 1024 * 1024;

/** The directories of this process's browsers. */
const own = new Set<string>();

/**
 * A name for the directory one browser prints into, its `TMPDIR` too (F262),
 * which no other browser has, and which {@link makePrintDir} makes. Firefox
 * writes a print into a temporary file and renames it once it is complete,
 * so both must be on one file system, on every deployment. It lies in the sidecar's own
 * temporary directory, never in a profile: no page's print stays on the
 * personas volume.
 */
export function printDirName(root: string = tmpdir()): string {
  return path.join(root, `${PREFIX}${String(process.pid)}-${randomBytes(4).toString('hex')}`);
}

/** Makes a browser's print directory. */
export async function makePrintDir(directory: string): Promise<void> {
  own.add(directory);
  try {
    await mkdir(directory, { mode: 0o700 });
  } catch (error) {
    own.delete(directory);
    throw error;
  }
}

/** Removes a browser's print directory, once its browser is gone. */
export async function dropPrintDir(directory: string): Promise<void> {
  await rm(directory, { recursive: true, force: true });
  own.delete(directory);
}

/**
 * How many bytes the prints in a print directory have; 0 for one that is
 * not there. What else Firefox puts into its temporary directory
 * (`mozilla-temp-…`, a page's own data) is not counted.
 */
export function printDirBytes(directory: string): number {
  let bytes = 0;
  try {
    for (const name of readdirSync(directory)) {
      if (name !== PRINTED_FILE && !KEYS_FILE.test(name) && !PRINT_FILE.test(name)) {
        continue;
      }
      // A print renames its file at any time.
      bytes += statSync(path.join(directory, name), { throwIfNoEntry: false })?.size ?? 0;
    }
  } catch {
    // The directory went: so did what it held.
  }
  return bytes;
}

/** The file of a print of the shortcut in one tab, as a print asks for it. */
export interface KeysFile {
  /** Whether it is there: Firefox gives it that name once it is complete. */
  there(): boolean;
  /** The prints Firefox is writing, that one or others, by the names of their files until they are complete. */
  writing(): readonly string[];
  read(): Promise<Buffer>;
  /** Removes it, and every other print that is complete: nobody reads those. */
  drop(): Promise<void>;
}

/** The file the shortcut prints this tab into, in this directory. */
export function keysFile(directory: string, tab: number): KeysFile {
  const file = path.join(directory, `keys-${String(tab)}.pdf`);
  return {
    there: () => existsSync(file),
    writing: () => readdirSync(directory).filter((name) => PRINT_FILE.test(name)),
    read: () => readFile(file),
    drop: async () => {
      for (const name of await readdir(directory)) {
        if (name === PRINTED_FILE || KEYS_FILE.test(name)) {
          await rm(path.join(directory, name), { force: true });
        }
      }
    },
  };
}

/** Whether a process of that id runs. */
function runs(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}

/** Whether a process was started with the directory in its environment: a browser that outlived its sidecar. */
async function inUse(directory: string): Promise<boolean> {
  const pids = (await readdir('/proc').catch(() => [])).filter((name) => /^\d+$/.test(name));
  const found = await Promise.all(
    pids.map((pid) =>
      readFile(`/proc/${pid}/environ`, 'latin1').then(
        (environment) => environment.split('\0').includes(`TMPDIR=${directory}`),
        () => false,
      ),
    ),
  );
  return found.includes(true);
}

/**
 * Removes the print directories a sidecar that was killed left behind.
 * One of a sidecar that runs, or of a browser that still does, stays.
 */
export async function dropLeftPrintDirs(log: EngineLog, root: string = tmpdir()): Promise<void> {
  for (const name of await readdir(root).catch(() => [])) {
    const pid = new RegExp(`^${PREFIX}(\\d+)-[0-9a-f]{8}$`).exec(name)?.[1];
    const directory = path.join(root, name);
    // A container that starts again gives the sidecar the same process id.
    const another = Number(pid) !== process.pid;
    if (pid === undefined || own.has(directory) || (another && runs(Number(pid)))) {
      continue;
    }
    try {
      if (!(await inUse(directory))) {
        await rm(directory, { recursive: true, force: true });
        log.info({ directory }, 'a left print directory was removed');
      }
    } catch (error) {
      log.warn({ err: error, directory }, 'a left print directory could not be removed');
    }
  }
}
