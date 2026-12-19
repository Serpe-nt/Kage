import type { EngineLog } from '../engine.js';

import { X11Connection, X11Error } from './connection.js';

/**
 * Gives the largest window shown on a display the keyboard focus, as a
 * window manager does with the window it activates.
 *
 * A bare X server has no window manager: the keyboard goes to the window
 * under the pointer, and no window is given the focus when it opens. The
 * Firefox engine gives its window the focus, as a desktop does (the
 * review of #115, with Firefox's composing of dead keys). A window that is
 * not shown yet is waited for, up to `waitMs`; one that goes before it
 * has the focus is looked for again. Returns the window, or `null` when
 * none was shown in time.
 *
 * @throws {X11Error} when the display cannot be reached.
 */
export async function focusTopWindow(display: string, waitMs = 2000): Promise<number | null> {
  const connection = await X11Connection.connect(display);
  try {
    return await focusTopWindowOn(connection, waitMs);
  } finally {
    connection.close();
  }
}

/**
 * {@link focusTopWindow} at its best: it never fails what it serves (a
 * launch, a tab), and says in the log when no window took the focus.
 */
export async function giveTopWindowFocus(
  display: string,
  log: EngineLog,
  waitMs = 2000,
): Promise<void> {
  try {
    if ((await focusTopWindow(display, waitMs)) === null) {
      log.warn({ display, wait_ms: waitMs }, 'no window was shown to give the keyboard focus');
    }
  } catch (error) {
    log.warn(
      { display, error: error instanceof Error ? error.message : String(error) },
      'the keyboard focus could not be given to a window',
    );
  }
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
    const window = await largestShownWindow(connection);
    if (window !== null) {
      try {
        connection.setInputFocus(window);
        await connection.sync();
        return window;
      } catch (error) {
        // The window went (or was unmapped) after it was chosen: look again.
        if (!(error instanceof X11Error) || error.code === null) {
          throw error;
        }
      }
    }
    if (Date.now() >= until) {
      return null;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

/**
 * The largest window shown on the root window that a window manager would
 * focus (not override-redirect: menus, tooltips); `null` when none is.
 */
async function largestShownWindow(connection: X11Connection): Promise<number | null> {
  let chosen: { window: number; area: number } | null = null;
  for (const window of await connection.queryTree(connection.setup.root)) {
    // A window may go between the two requests: it is not shown then.
    const state = await connection.windowState(window).catch(() => null);
    const area = state === null ? 0 : state.width * state.height;
    if (state?.viewable === true && !state.overrideRedirect && area >= (chosen?.area ?? 1)) {
      chosen = { window, area };
    }
  }
  return chosen?.window ?? null;
}
