import type { EngineLog } from '../engine.js';

import { X11Connection, X11Error } from './connection.js';

/**
 * How long connecting to a display may take, however short the work it is
 * for: a display that answers does so within a few milliseconds.
 */
const CONNECT_FLOOR_MS = 250;

/** How often the windows of a display are looked at while one is waited for. */
const LOOK_MS = 50;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * Runs `work` on a connection of its own to a display, and closes it.
 * Everything, connecting included, takes `withinMs` at most (at least
 * {@link CONNECT_FLOOR_MS}): a display that stops answering does not hold
 * its caller (F271).
 *
 * @throws {X11Error} when the display cannot be reached or does not answer in time.
 */
async function onDisplay<T>(
  display: string,
  withinMs: number,
  work: (connection: X11Connection, until: number) => Promise<T>,
): Promise<T> {
  const bound = Math.max(CONNECT_FLOOR_MS, withinMs);
  const until = Date.now() + withinMs;
  // Set from the work and the end alike, which a narrowed local would not show.
  const state: { connection: X11Connection | null; over: boolean } = {
    connection: null,
    over: false,
  };
  let timer: NodeJS.Timeout | undefined;
  const job = (async () => {
    const opened = await X11Connection.connect(display, bound);
    if (state.over) {
      opened.close();
      throw new X11Error(`the X server at ${display} did not answer within ${String(bound)} ms`);
    }
    state.connection = opened;
    return work(opened, until);
  })();
  const late = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      reject(new X11Error(`the X server at ${display} did not answer within ${String(bound)} ms`));
    }, bound);
  });
  try {
    return await Promise.race([job, late]);
  } finally {
    state.over = true;
    clearTimeout(timer);
    // Its requests that wait are refused with it: the work ends too.
    state.connection?.close();
    job.catch(() => undefined);
  }
}

/** Whether an error is the server's refusal of one request (a window that went), not a broken connection. */
const refused = (error: unknown) => error instanceof X11Error && error.code !== null;

/** A window shown on the root, with its area and its size. */
interface ShownWindow {
  readonly window: number;
  readonly area: number;
  readonly size: string;
}

/**
 * The windows shown on the root that a window manager would focus (not
 * override-redirect: menus, tooltips), bottom of the stack first, with
 * their area.
 */
async function shownWindowsOn(connection: X11Connection): Promise<ShownWindow[]> {
  const shown: ShownWindow[] = [];
  for (const window of await connection.queryTree(connection.setup.root)) {
    // A window may go between the two requests: it is not shown then.
    const state = await connection.windowState(window).catch(() => null);
    if (state?.viewable === true && !state.overrideRedirect) {
      shown.push({
        window,
        area: state.width * state.height,
        size: `${String(state.width)}x${String(state.height)}`,
      });
    }
  }
  return shown;
}

/** The largest of some windows; `null` when there is none. */
function largest(windows: readonly ShownWindow[]): number | null {
  let chosen: ShownWindow | null = null;
  for (const entry of windows) {
    if (entry.area >= (chosen?.area ?? 1)) {
      chosen = entry;
    }
  }
  return chosen?.window ?? null;
}

/**
 * Raises a window above the others and gives it the keyboard focus, as a
 * window manager does with the window a person clicks or goes back to.
 * Whether it was there to take them: `false` for a window that went
 * (`BadWindow`, `BadMatch`).
 *
 * It is raised just above the highest window a window manager would
 * focus, and never above the browser's own menus and lists
 * (override-redirect windows), which stay where they are, above it.
 *
 * @throws {X11Error} when the connection fails.
 */
export async function activateWindowOn(
  connection: X11Connection,
  window: number,
): Promise<boolean> {
  try {
    const top = (await shownWindowsOn(connection)).at(-1)?.window ?? null;
    if (top !== null && top !== window) {
      connection.raiseWindow(window, top);
    }
    connection.setInputFocus(window);
    await connection.sync();
    return true;
  } catch (error) {
    if (refused(error)) {
      return false;
    }
    throw error;
  }
}

/**
 * Gives the largest window shown on a display the keyboard focus, and
 * raises it, as a window manager does with the window it activates.
 *
 * A bare X server has no window manager: the keyboard goes to the window
 * under the pointer, and no window is given the focus when it opens. The
 * Firefox engine gives its window the focus, as a desktop does (the
 * review of #115, with Firefox's composing of dead keys). A window that is
 * not shown yet is waited for, up to `waitMs`; one that goes before it
 * has the focus is looked for again. Returns the window, or `null` when
 * none was shown in time. All of it takes `waitMs` at most (F271).
 *
 * @throws {X11Error} when the display cannot be reached or does not answer in time.
 */
export function focusTopWindow(display: string, waitMs = 2000): Promise<number | null> {
  return onDisplay(display, waitMs, (connection, until) =>
    focusTopWindowOn(connection, until - Date.now()),
  );
}

/**
 * {@link focusTopWindow} on a connection the caller holds (and closes).
 *
 * @throws {X11Error} when the connection fails, but not for a window that
 *   went between its choice and its focus (`BadWindow`, `BadMatch`).
 */
export async function focusTopWindowOn(
  connection: X11Connection,
  waitMs = 2000,
): Promise<number | null> {
  const until = Date.now() + waitMs;
  for (;;) {
    const window = largest(await shownWindowsOn(connection));
    // The window went (or was unmapped) after it was chosen: look again.
    if (window !== null && (await activateWindowOn(connection, window))) {
      return window;
    }
    if (Date.now() >= until) {
      return null;
    }
    await sleep(LOOK_MS);
  }
}

/**
 * What a window manager does for a browser on a bare display (F271,
 * F281): it knows which window holds the open tab, and when the persona
 * goes back to that tab, or a window in front of it closes, it raises that
 * window above every other (a window a page opened at its own size stays
 * open, behind it) and gives it the keyboard focus.
 *
 * Nothing here ever fails what it serves (a launch, a tab, a step): it
 * says in the log what it could not do, and each call is bounded in time,
 * the connection to the display included.
 */
export class WindowFocus {
  private window: number | null;

  /**
   * @param display the browser's own display.
   * @param window the window of the open tab, where it is known.
   */
  constructor(
    private readonly display: string,
    private readonly log: EngineLog,
    window: number | null = null,
  ) {
    this.window = window;
  }

  /** The window of the open tab, as far as it is known. */
  get current(): number | null {
    return this.window;
  }

  /**
   * The windows shown now: what a fresh tab's window is told apart from
   * ({@link WindowFocus.adopt}). `null` when the display could not say.
   */
  async shown(withinMs = 500): Promise<readonly number[] | null> {
    try {
      return await onDisplay(this.display, withinMs, async (connection) =>
        (await shownWindowsOn(connection)).map((entry) => entry.window),
      );
    } catch (error) {
      this.warn(error, 'the windows of the display could not be listed');
      return null;
    }
  }

  /**
   * Takes the window shown since `before` as the open tab's: the browser
   * opens a fresh tab in a window of its own, of the size of the window
   * before. Waits for it up to `withinMs`. Where several came (a page of
   * the tab before opened one meanwhile), one of that size is taken, the
   * largest where none is. The window known before stays where none came,
   * or where `before` is not known.
   */
  async adopt(before: readonly number[] | null, withinMs = 1000): Promise<void> {
    if (before === null) {
      return;
    }
    const known = new Set(before);
    try {
      const window = await onDisplay(this.display, withinMs, async (connection, until) => {
        for (;;) {
          const shown = await shownWindowsOn(connection);
          const size = shown.find((entry) => entry.window === this.window)?.size;
          const fresh = shown.filter((entry) => !known.has(entry.window));
          const alike = fresh.filter((entry) => entry.size === size);
          const chosen = largest(alike.length > 0 ? alike : fresh);
          if (chosen !== null || Date.now() >= until) {
            return chosen;
          }
          await sleep(LOOK_MS);
        }
      });
      if (window === null) {
        this.log.warn(
          { display: this.display, wait_ms: withinMs },
          'no window was shown for the fresh tab',
        );
        return;
      }
      this.window = window;
    } catch (error) {
      this.warn(error, 'the window of the fresh tab could not be found');
    }
  }

  /**
   * Raises the open tab's window and gives it the keyboard focus. Where it
   * is not known, or went, the largest window shown takes its place, as at
   * a launch, waited for up to `withinMs`. Returns the window that has the
   * focus; `null` when none could be given it.
   */
  async activate(withinMs = 500): Promise<number | null> {
    const known = this.window;
    try {
      const window = await onDisplay(this.display, withinMs, async (connection, until) => {
        if (known !== null && (await activateWindowOn(connection, known))) {
          return known;
        }
        return focusTopWindowOn(connection, until - Date.now());
      });
      if (window === null) {
        this.log.warn(
          { display: this.display, wait_ms: withinMs },
          'no window was shown to give the keyboard focus',
        );
      } else if (window !== known) {
        if (known !== null) {
          this.log.warn(
            { display: this.display, window, gone: known },
            "the open tab's window went: the largest window shown has the keyboard focus",
          );
        }
        this.window = window;
      }
      return window;
    } catch (error) {
      this.warn(error, 'the keyboard focus could not be given to a window');
      return null;
    }
  }

  private warn(error: unknown, message: string): void {
    this.log.warn(
      { display: this.display, error: error instanceof Error ? error.message : String(error) },
      message,
    );
  }
}
