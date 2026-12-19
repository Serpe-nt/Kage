import { X11Connection } from './connection.js';

/**
 * Gives the largest window shown on a display the keyboard focus, as a
 * window manager does with the window it activates.
 *
 * A bare X server has no window manager: the keyboard goes to the window
 * under the pointer, and no window is given the focus when it opens. The
 * Firefox engine gives its window the focus at launch, as a desktop does
 * (the review of #115, with Firefox's composing of dead keys). A window
 * that is not shown yet is waited for, up to
 * `waitMs`. Returns the window, or `null` when none was shown in time.
 *
 * @throws {X11Error} when the display cannot be reached.
 */
export async function focusTopWindow(display: string, waitMs = 2000): Promise<number | null> {
  const connection = await X11Connection.connect(display);
  try {
    const until = Date.now() + waitMs;
    for (;;) {
      const window = await largestShownWindow(connection);
      if (window !== null) {
        connection.setInputFocus(window);
        await connection.sync();
        return window;
      }
      if (Date.now() >= until) {
        return null;
      }
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  } finally {
    connection.close();
  }
}

/** The largest window shown on the root window; `null` when none is. */
async function largestShownWindow(connection: X11Connection): Promise<number | null> {
  let chosen: { window: number; area: number } | null = null;
  for (const window of await connection.queryTree(connection.setup.root)) {
    // A window may go between the two requests: it is not shown then.
    const state = await connection.windowState(window).catch(() => null);
    const area = state === null ? 0 : state.width * state.height;
    if (state?.viewable === true && area >= (chosen?.area ?? 1)) {
      chosen = { window, area };
    }
  }
  return chosen?.window ?? null;
}
