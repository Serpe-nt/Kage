import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, readFileSync, rmSync } from 'node:fs';
import { promisify } from 'node:util';

import type { ClaimedOs } from '@kage/contract';

import { EngineError } from './engine.js';
import { X11Connection } from './x11/connection.js';
import { announceDesktop, type WorkArea } from './x11/desktop.js';
import { KEYSYM_META } from './x11/keysyms.js';

const run = promisify(execFile);

/** First display number the sidecar uses; low numbers belong to a desktop session. */
export const FIRST_DISPLAY = 100;

/** How many display numbers are tried before giving up. */
export const DISPLAY_RANGE = 200;

/** How long an X server may take until it answers a client. */
const START_TIMEOUT_MS = 10_000;

const socketOf = (display: number) => `/tmp/.X11-unix/X${display}`;
const lockOf = (display: number) => `/tmp/.X${display}-lock`;
/** What an X server writes its lock as before it has the number; one it finds there costs it up to 6 s. */
const newLockOf = (display: number) => `/tmp/.tX${display}-lock`;

/** Whether a display number is unused on this machine: no X server's files are there. */
export const isDisplayFree = (display: number): boolean =>
  ![socketOf, lockOf, newLockOf].some((file) => existsSync(file(display)));

/** How many numbers another X server took first are passed over before a start gives up. */
const TAKEN_RETRIES = 10;

/** The pid an X server wrote into a lock file, or `null` where there is none. */
function pidIn(lock: string): number | null {
  try {
    const pid = Number(readFileSync(lock, 'utf8').trim());
    return Number.isInteger(pid) && pid > 0 ? pid : null;
  } catch {
    return null;
  }
}

/**
 * The live process that holds a display: the pid Xvfb wrote into its lock
 * file, or `null` while there is no lock or its process is gone (a server
 * that starts then takes the stale lock over).
 */
function holderOf(display: number): number | null {
  const pid = pidIn(lockOf(display));
  if (pid === null) {
    return null;
  }
  try {
    process.kill(pid, 0);
    return pid;
  } catch (error) {
    // EPERM: alive, another user's.
    return (error as NodeJS.ErrnoException).code === 'EPERM' ? pid : null;
  }
}

/**
 * Another X server holds the display number that was asked for: one that
 * another process (another engine, another sidecar on the host) started
 * between the number's check and this one's start.
 */
class DisplayTaken extends EngineError {
  constructor(readonly display: number) {
    super('browser_launch_failed', `the display :${display} is another X server's`);
  }
}

/**
 * An X server that ran and did not come up in its time (F296): another one
 * may, on another number.
 */
class DisplayNotUp extends EngineError {
  constructor(message: string, options?: ErrorOptions) {
    super('browser_launch_failed', message, options);
  }
}

/**
 * Removes what a server that ended without cleaning up (it was killed) left
 * of the number it held: with its files there the number would never be
 * given out again. Another server's are not touched.
 */
function sweep(display: number, pid: number | undefined): void {
  if (pid === undefined) {
    return;
  }
  if (pidIn(newLockOf(display)) === pid) {
    rmSync(newLockOf(display), { force: true });
  }
  if (pidIn(lockOf(display)) === pid) {
    rmSync(socketOf(display), { force: true });
    rmSync(lockOf(display), { force: true });
  }
}

/** A running virtual display. */
export interface VirtualDisplay {
  /** The value of `DISPLAY`, for example `:100`. */
  readonly name: string;
  /** Stops the X server. Safe to call more than once. */
  stop(): Promise<void>;
}

/** The geometry of a display in physical pixels. */
export interface DisplayGeometry {
  readonly width: number;
  readonly height: number;
  readonly depth: number;
}

/**
 * Hands out display numbers. Every persona context gets its own X server
 * with the persona's screen size (spec §10.3), so the number is taken for as
 * long as the context lives.
 */
export class DisplayPool {
  private readonly taken = new Set<number>();

  /**
   * @param isFree whether a display number is unused on this machine; injectable for tests.
   * @param startWithinMs how long one server may take until it answers; injectable for tests.
   */
  constructor(
    private readonly isFree: (display: number) => boolean = isDisplayFree,
    private readonly startWithinMs: number = START_TIMEOUT_MS,
  ) {}

  /**
   * Reserves a display number.
   *
   * @throws {EngineError} `browser_launch_failed` when none is free.
   */
  acquire(): number {
    for (let display = FIRST_DISPLAY; display < FIRST_DISPLAY + DISPLAY_RANGE; display += 1) {
      if (!this.taken.has(display) && this.isFree(display)) {
        this.taken.add(display);
        return display;
      }
    }
    throw new EngineError('browser_launch_failed', 'no free X display number');
  }

  /** Gives a display number back. */
  release(display: number): void {
    this.taken.delete(display);
  }

  /**
   * Reserves a display number and starts an X server on it: the number this
   * process's pool knows to be free, and, when another process's server
   * took it first, the next one. Two pools know nothing of each other's
   * numbers: two vitest workers started `:100` at the same moment, and the
   * one whose Xvfb lost went on to prepare the other's display (a
   * `setxkbmap` there hung for its 10 s on a GitHub runner).
   *
   * A server that does not come up in its time is ended, and one more is
   * started on another number (F296). The first start on a machine reads
   * some 180 MB from the disk, nearly all of it Mesa and LLVM between
   * listening and answering; what it read by then the second one finds in
   * memory. Both together have 20 s to come up, where the browser's launch
   * after them has 60 s or more.
   *
   * @throws {EngineError} `browser_launch_failed` as {@link startXvfb} does,
   *   when every number tried was another server's, or when the second
   *   server did not come up either.
   */
  async start(
    geometry: DisplayGeometry,
    options: DisplayOptions = {},
  ): Promise<{ readonly number: number; readonly display: VirtualDisplay }> {
    let slow: { readonly number: number; readonly error: DisplayNotUp } | null = null;
    try {
      for (let passed = 0; ;) {
        const number = this.acquire();
        try {
          const display = await startXvfb(number, geometry, options, this.startWithinMs);
          return { number, display };
        } catch (error) {
          if (error instanceof DisplayNotUp && slow === null) {
            // Its number is kept until the other start is over.
            slow = { number, error };
            continue;
          }
          // Given back either way: while another server holds it, its lock
          // keeps `acquire` off it, and the next number is tried.
          this.release(number);
          if (error instanceof DisplayNotUp && slow !== null) {
            throw new DisplayNotUp(`${error.message}; before it, ${slow.error.message}`, {
              cause: error,
            });
          }
          if (!(error instanceof DisplayTaken) || passed >= TAKEN_RETRIES) {
            throw error;
          }
          passed += 1;
        }
      }
    } finally {
      if (slow !== null) {
        this.release(slow.number);
      }
    }
  }
}

function stopProcess(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) {
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    const force = setTimeout(() => child.kill('SIGKILL'), 2000);
    child.once('exit', () => {
      clearTimeout(force);
      resolve();
    });
    child.kill('SIGTERM');
  });
}

/** The left Windows key of an X server's keyboard (`<LWIN>`), which a Mac's left Command key is in place of. */
export const COMMAND_KEYCODE = 133;

/**
 * Makes the left Windows key of a display the Command key. Its modifier stays:
 * applications take it for `Meta` either way.
 */
async function giveCommandKey(display: string): Promise<void> {
  const connection = await X11Connection.connect(display);
  try {
    connection.changeKeyboardMapping(COMMAND_KEYCODE, [KEYSYM_META]);
    await connection.sync();
  } finally {
    connection.close();
  }
}

/** What a display is given besides its size. */
export interface DisplayOptions {
  /**
   * The keyboard layout of the display, as the X keyboard extension names
   * it (`de`, `fr`, `gb`, …), with a variant in parentheses (`ch(fr)`;
   * {@link keyboardLayoutOf}). The keys the behavior engine presses produce
   * this layout's characters, and `KeyboardEvent.code` relates to `key` as
   * on that keyboard. Absent: the server's default, `us`.
   */
  readonly layout?: string;
  /**
   * Whether the keyboard is a Mac's (F529): the key beside the space bar
   * that others have for Windows is Command, `Meta`.
   */
  readonly commandKey?: boolean;
  /**
   * The part of the screen a panel or a taskbar leaves free. Published as
   * the desktop's work area, so that the browser's `screen.avail*` values
   * are smaller than the screen, as on a desktop. Absent: nothing is said of it.
   */
  readonly workArea?: WorkArea;
}

/**
 * Layouts by language and region, where people of the language in that
 * country type on another layout than the country's main one, or than the
 * language's (QA round four typing-03): Quebec's keyboards are Canadian
 * French (QWERTY), French- and Italian-speaking Switzerland types on the
 * Swiss French layout (the Swiss keyboard, `é` where Swiss German has
 * `ö`), and so does Luxembourg's French; Brazil types on ABNT2. Each is
 * the default the operating systems give the locale: Microsoft's "Default
 * Input Profiles (Input Locales) in Windows"
 * (https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/default-input-locales-for-windows-language-packs,
 * updated 2024-09-02) gives fr-CA the Canadian French keyboard
 * (0C0C:00001009, xkb's `ca(fr)`), fr-CH Swiss French (100C:0000100C),
 * pt-BR Portuguese (Brazil ABNT), es-US Latin American (540A:0000080A).
 * lb-LU gets the Luxembourgish keyboard (046E:0000046E), which as far as
 * Kage knows is Windows' Swiss French layout under another name; xkb has
 * no Luxembourgish layout, so `ch(fr)` (not checked key by key).
 */
const LAYOUT_BY_LOCALE: Readonly<Record<string, string>> = {
  'fr-ca': 'ca(fr)',
  'fr-ch': 'ch(fr)',
  'it-ch': 'ch(fr)',
  'fr-lu': 'ch(fr)',
  'lb-lu': 'ch(fr)',
  'pt-br': 'br',
  'es-us': 'latam',
};

/**
 * Where Windows gives a locale another keyboard than a Linux desktop does
 * (the review of #115): Romanian is the standard layout there ("Romanian
 * (Standard) keyboard (0418:00010418)" in Microsoft's table above; `ă`,
 * `â`, `î` on keys, no AltGr), which xkb has as a variant (Linux
 * defaults to the secondary layout of the standard). macOS has no such
 * table that Kage knows of: a persona that claims it types as one that
 * claims Windows (unsourced).
 */
const LAYOUT_BY_LOCALE_OFF_LINUX: Readonly<Record<string, string>> = {
  ro: 'ro(std)',
};

/** Countries of Latin America (and `419`, the region itself), whose Spanish is typed on `latam`. */
const LATIN_AMERICA: ReadonlySet<string> = new Set([
  '419',
  'ar',
  'bo',
  'cl',
  'co',
  'cr',
  'cu',
  'do',
  'ec',
  'gt',
  'hn',
  'mx',
  'ni',
  'pa',
  'pe',
  'pr',
  'py',
  'sv',
  'uy',
  've',
]);

const LAYOUT_BY_REGION: Readonly<Record<string, string>> = {
  de: 'de',
  at: 'at',
  ch: 'ch',
  li: 'ch',
  fr: 'fr',
  be: 'be',
  gb: 'gb',
  ie: 'ie',
  it: 'it',
  es: 'es',
  pt: 'pt',
  us: 'us',
  nl: 'us',
  pl: 'pl',
  se: 'se',
  no: 'no',
  dk: 'dk',
  fi: 'fi',
  cz: 'cz',
};

const LAYOUT_BY_LANGUAGE: Readonly<Record<string, string>> = {
  de: 'de',
  fr: 'fr',
  it: 'it',
  es: 'es',
  pt: 'pt',
  pl: 'pl',
  sv: 'se',
  da: 'dk',
  fi: 'fi',
  cs: 'cz',
  nb: 'no',
  ro: 'ro',
};

/**
 * The keyboard layout people of a locale type on, as `setxkbmap` names it,
 * with its variant in parentheses where it is not the layout's default
 * (`ch(fr)`). The language and the region together decide first (`fr-CA`,
 * `fr-CH`, Spanish in Latin America), then the region alone (`de-AT`),
 * then the language's main country; anything unknown gets the layout
 * most keyboards are sold with. Up to F243 only the region or else the
 * language decided: `fr-CA` typed on France's AZERTY, `fr-CH` and `it-CH`
 * on Swiss German, `fr-LU` on AZERTY.
 *
 * @param os the operating system the persona claims: where Windows gives
 *   a locale another keyboard than Linux does, a persona that claims
 *   Windows or macOS types on Windows' (Romanian).
 */
export function keyboardLayoutOf(locale: string, os: ClaimedOs): string {
  const { language, region } = languageAndRegionOf(locale);
  const offLinux =
    os === 'linux'
      ? undefined
      : (LAYOUT_BY_LOCALE_OFF_LINUX[region === undefined ? language : `${language}-${region}`] ??
        (region === undefined ? undefined : LAYOUT_BY_LOCALE_OFF_LINUX[language]));
  if (offLinux !== undefined) {
    return offLinux;
  }
  if (region === undefined) {
    return LAYOUT_BY_LANGUAGE[language] ?? 'us';
  }
  if (language === 'es' && LATIN_AMERICA.has(region)) {
    return 'latam';
  }
  return (
    LAYOUT_BY_LOCALE[`${language}-${region}`] ??
    LAYOUT_BY_REGION[region] ??
    LAYOUT_BY_LANGUAGE[language] ??
    'us'
  );
}

/**
 * The language and the region of a BCP 47 tag, skipping a script
 * (`sr-Latn-RS`: `sr` and `rs`); the region is two letters or three
 * digits (`419`). Lower case. Up to the review of #115 a script was read
 * as the region.
 */
export function languageAndRegionOf(locale: string): {
  readonly language: string;
  readonly region: string | undefined;
} {
  const [language = 'en', ...rest] = locale.toLowerCase().split(/[-_]/);
  const subtags = /^[a-z]{4}$/.test(rest[0] ?? '') ? rest.slice(1) : rest;
  const region = /^([a-z]{2}|\d{3})$/.test(subtags[0] ?? '') ? subtags[0] : undefined;
  return { language: language === '' ? 'en' : language, region };
}

/**
 * The arguments of `setxkbmap` for a layout as {@link keyboardLayoutOf}
 * names it: `ch(fr)` is the layout `ch` with the variant `fr`.
 *
 * @throws {EngineError} `browser_launch_failed` for a name that is no layout.
 */
export function setxkbmapArguments(layout: string): string[] {
  const match = /^([a-z]+)(?:\(([a-z0-9_]+)\))?$/.exec(layout);
  if (match?.[1] === undefined) {
    throw new EngineError(
      'browser_launch_failed',
      `not a keyboard layout: ${JSON.stringify(layout)}`,
    );
  }
  return ['-layout', match[1], ...(match[2] === undefined ? [] : ['-variant', match[2]])];
}

/**
 * Starts an X virtual framebuffer with one screen of the given geometry and
 * waits until it answers a client. It listens some time before it does:
 * until then it loads Mesa and compiles its keyboard, and heeds no
 * `SIGTERM` (F296). A window on it that asks for the whole screen gets it
 * ({@link announceDesktop}).
 *
 * The server listens on its Unix socket only, never on TCP. The display is
 * up when its lock names this Xvfb and the server answers a client; a lock
 * of another live process means another server holds the number, and this
 * one stops (see {@link DisplayPool.start}).
 *
 * @param withinMs how long the server may take until it answers.
 * @throws {EngineError} `browser_launch_failed` when Xvfb is missing, exits
 *   or does not come up in time (the message says how far it came), or when
 *   the display cannot be prepared.
 */
export async function startXvfb(
  display: number,
  geometry: DisplayGeometry,
  options: DisplayOptions = {},
  withinMs: number = START_TIMEOUT_MS,
): Promise<VirtualDisplay> {
  const name = `:${display}`;
  const screen = `${geometry.width}x${geometry.height}x${geometry.depth}`;
  const child = spawn('Xvfb', [name, '-screen', '0', screen, '-nolisten', 'tcp', '-noreset'], {
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  let stderr = '';
  child.stderr.on('data', (chunk: Buffer) => {
    stderr = (stderr + chunk.toString('utf8')).slice(-2000);
  });
  const lastLine = () => stderr.trim().split('\n').at(-1) ?? '';
  child.once('exit', () => {
    sweep(display, child.pid);
  });

  const failure = new Promise<never>((_resolve, reject) => {
    child.once('error', (error) => {
      reject(
        new EngineError('browser_launch_failed', `Xvfb could not be started: ${error.message}`, {
          cause: error,
        }),
      );
    });
    child.once('exit', (code, signal) => {
      reject(
        new EngineError(
          'browser_launch_failed',
          `Xvfb ${name} (${screen}) exited with ${code ?? signal ?? 'no status'}: ${lastLine()}`,
        ),
      );
    });
  });
  // The rejection is observed below or after the server is up; an exit
  // after a clean stop must not become an unhandled rejection.
  failure.catch(() => undefined);

  const started = Date.now();
  const deadline = started + withinMs;
  // How far it came, for the error (F296).
  const reached: string[] = [];
  const reaches = (stage: string) => {
    reached.push(`${stage} after ${Date.now() - started} ms`);
  };
  const later = async (missing: string) => {
    if (Date.now() >= deadline) {
      throw new DisplayNotUp(
        `Xvfb ${name} did not come up within ${withinMs} ms (${[...reached, `no ${missing}`].join(', ')}; its last line: ${lastLine() || 'none'})`,
      );
    }
    await new Promise((resolve) => setTimeout(resolve, 25));
  };
  const ready = (async () => {
    // The lock comes first, and names the server that holds the display.
    for (;;) {
      const holder = holderOf(display);
      if (holder !== null && holder !== child.pid) {
        throw new DisplayTaken(display);
      }
      if (holder === child.pid) {
        break;
      }
      await later('lock of its own');
    }
    reaches('lock');
    while (!existsSync(socketOf(display))) {
      await later('socket');
    }
    reaches('socket');
    // The socket is there once the server listens; it answers once it has
    // started.
    for (;;) {
      const answered = await X11Connection.connect(name, Math.max(1, deadline - Date.now())).then(
        (connection) => {
          connection.close();
          return true;
        },
        () => false,
      );
      if (answered) {
        break;
      }
      await later('answer');
    }
  })();

  let desktop: { close(): void };
  try {
    await Promise.race([ready, failure]);
    if (options.layout !== undefined) {
      await run('setxkbmap', ['-display', name, ...setxkbmapArguments(options.layout)], {
        timeout: 10_000,
      });
    }
    if (options.commandKey === true) {
      await giveCommandKey(name);
    }
    desktop = await announceDesktop(name, options.workArea ?? null);
  } catch (error) {
    if (error instanceof DisplayNotUp) {
      // It serves nobody and would not heed a `SIGTERM` yet.
      child.kill('SIGKILL');
    }
    await stopProcess(child);
    // An Xvfb that found the display held exits on its own: it is the
    // other server's number all the same.
    const holder = holderOf(display);
    if (holder !== null && holder !== child.pid) {
      throw new DisplayTaken(display);
    }
    if (error instanceof EngineError) {
      throw error;
    }
    const reason = (error instanceof Error ? error.message : String(error)).split('\n')[0] ?? '';
    throw new EngineError(
      'browser_launch_failed',
      `the display ${name} could not be prepared: ${reason}`,
      { cause: error },
    );
  }
  const held = desktop;
  return {
    name,
    stop: async () => {
      held.close();
      await stopProcess(child);
    },
  };
}
