import type { EngineLog } from '../engine.js';

import { X11Connection, X11Error, type WindowChange } from './connection.js';

/**
 * How long connecting to a display may take, however short the work it is
 * for: a display that answers does so within a few milliseconds.
 */
const CONNECT_FLOOR_MS = 250;

/** How often the windows of a display are looked at while one is waited for. */
const LOOK_MS = 50;

/** How often in a row the focus of a window that went is given to the open tab's without a rest between. */
const RESTORES = 20;

/** How often a window is given the focus, or none, as a dialog that keeps it from input comes and goes. */
const HELD_LOOKS = 5;

/**
 * How long a window that was made is waited for until it is shown. The
 * browser showed its own 76 to 355 ms after it made them, the slowest on
 * two processors that three browsers shared (measured, F282).
 */
const COMING_MS = 2000;

/** How long the display is asked who has the focus: it answers within a few milliseconds. */
const FOCUS_ASK_MS = 500;

/** The rows at the top of the browser's window that hold its tabs. */
const TAB_ROWS = 32;

/**
 * How bright anything there may be while the window is greyed out: white is
 * 255, and 127 under a message (measured, F389).
 */
const GREYED_MOST = 160;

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

/** `WM_HINTS`: whether its first flag, that the input field means something, is set. */
const INPUT_HINT = 1;

/** The names {@link wantsOf} reads, as the display numbers them. */
const atomsOf = (connection: X11Connection) =>
  Promise.all([
    connection.internAtom('WM_HINTS'),
    connection.internAtom('_NET_WM_WINDOW_TYPE'),
    connection.internAtom('_NET_WM_USER_TIME'),
    connection.internAtom('_NET_WM_USER_TIME_WINDOW'),
    connection.internAtom('_NET_WM_WINDOW_TYPE_NORMAL'),
    connection.internAtom('_NET_WM_WINDOW_TYPE_DIALOG'),
    connection.internAtom('_NET_WM_WINDOW_TYPE_UTILITY'),
    connection.internAtom('_NET_WM_STATE'),
    connection.internAtom('_NET_WM_STATE_MODAL'),
    connection.internAtom('WM_TRANSIENT_FOR'),
  ]);
type Atoms = Awaited<ReturnType<typeof atomsOf>>;

/** What a window that opens says of itself to a window manager. */
interface Wants {
  /** Whether it is to have the focus. */
  readonly focused: boolean;
  /** Whether it is a dialog of the browser's own (a file or a colour to choose), of no page. */
  readonly dialog: boolean;
  /** The window that takes no input while this one is open (a file to choose), where there is one. */
  readonly blocks: number | null;
}

/**
 * What a window manager reads of a window that opens. No focus to one that takes no input (`WM_HINTS`), that
 * asks for none as it opens (`_NET_WM_USER_TIME` 0) or whose first type is
 * another than a window, a dialog or a tool of one.
 */
async function wantsOf(connection: X11Connection, window: number, atoms: Atoms): Promise<Wants> {
  const [hintsOf, typeOf, timeOf, keeperOf, normal, dialog, utility, stateOf, modal, parentOf] =
    atoms;
  // Asked for all at once: a window may live for a few milliseconds only.
  const [hints, types, time, keeper, states, parent] = await Promise.all([
    connection.property(window, hintsOf),
    connection.property(window, typeOf),
    connection.property(window, timeOf),
    connection.property(window, keeperOf),
    connection.property(window, stateOf),
    connection.property(window, parentOf),
  ]);
  const [flags = 0, input = 1] = hints;
  const [type = normal] = types;
  // GTK keeps the time on a window of its own.
  const kept =
    keeper[0] === undefined
      ? []
      : await connection.property(keeper[0], timeOf).catch((): number[] => []);
  return {
    focused:
      ((flags & INPUT_HINT) === 0 || input !== 0) &&
      [normal, dialog, utility].includes(type) &&
      (kept[0] ?? time[0]) !== 0,
    dialog: type === dialog,
    blocks: states.includes(modal) ? (parent[0] ?? null) : null,
  };
}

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
 * @param held whether a modal dialog keeps it from input: it is raised, and no window has the
 *   focus. Asked again once that is done, as a dialog may open or go meanwhile.
 * @throws {X11Error} when the connection fails.
 */
export async function activateWindowOn(
  connection: X11Connection,
  window: number,
  held: () => boolean = () => false,
): Promise<boolean> {
  try {
    const top = (await shownWindowsOn(connection)).at(-1)?.window ?? null;
    if (top !== null && top !== window) {
      connection.raiseWindow(window, top);
    }
    for (let nth = 0; nth < HELD_LOOKS; nth += 1) {
      const was = held();
      if (was) {
        connection.setInputFocus(0, 'none');
      } else {
        connection.setInputFocus(window);
      }
      await connection.sync();
      if (held() === was) {
        break;
      }
    }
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
 * @param held whether a modal dialog keeps a window from input, as {@link activateWindowOn} asks.
 * @throws {X11Error} when the connection fails, but not for a window that
 *   went between its choice and its focus (`BadWindow`, `BadMatch`).
 */
export async function focusTopWindowOn(
  connection: X11Connection,
  waitMs = 2000,
  held: (window: number) => boolean = () => false,
): Promise<number | null> {
  const until = Date.now() + waitMs;
  for (;;) {
    const window = largest(await shownWindowsOn(connection));
    // The window went (or was unmapped) after it was chosen: look again.
    if (window !== null && (await activateWindowOn(connection, window, () => held(window)))) {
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
 * open, behind it) and gives it the keyboard focus. While it watches
 * ({@link WindowFocus.watch}), a window that opens has the keyboard focus
 * at once, and as it goes the open tab's window has it back (F282). It may
 * watch from before the browser starts: the first window that
 * {@link WindowFocus.activate} gives the focus is the open tab's then, and
 * what came before it is no window a page opened. Once it was asked for one,
 * found or not, a page's windows are told apart as ever.
 *
 * Nothing here ever fails what it serves (a launch, a tab, a step): it
 * says in the log what it could not do, and each call is bounded in time,
 * the connection to the display included.
 */
export class WindowFocus {
  private window: number | null;
  /** The windows of pages that opened besides the open tab's, until each goes. */
  private readonly opened = new Set<number>();
  /** The modal dialogs that are open, each with the window it keeps from input. */
  private readonly modals = new Map<number, number>();
  /**
   * The windows that were made and are not shown yet, or not given the focus
   * yet, each with when it is waited for no more (`performance.now()`).
   */
  private readonly coming = new Map<number, number>();
  /** When each window was made since the watch began (`performance.now()`). */
  private readonly came: number[] = [];
  private watching: X11Connection | null = null;
  /** Whether the focus a window left is being given to the open tab's. */
  private restoring = false;
  /** Whether a window went since that last looked who has the focus. */
  private again = false;
  /** Whether the log says already that no window could be given the focus. */
  private without = false;
  /** Whether the browser starts still: the open tab's window was not asked for yet. */
  private starting: boolean;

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
    this.starting = window === null;
  }

  /** The window of the open tab, as far as it is known. */
  get current(): number | null {
    return this.window;
  }

  /**
   * Gives every window that opens the keyboard focus as it is shown, and
   * the open tab's window as that one goes, as a window manager does, until
   * {@link WindowFocus.end}. The page behind then hears a `blur` of any
   * window, one that closes as it loads too: without this Firefox told it
   * only once the page of the window had taken the focus, some 50 ms
   * later, which such a window may not live to see (F282).
   */
  async watch(withinMs = 2000): Promise<void> {
    let opened: X11Connection | null = null;
    let timer: NodeJS.Timeout | undefined;
    try {
      const connection = await X11Connection.connect(this.display, withinMs);
      opened = connection;
      // A display that stops answering now does not hold the launch.
      timer = setTimeout(() => {
        connection.close();
      }, withinMs);
      const atoms = await atomsOf(connection);
      connection.watchWindows(
        (change) => {
          void this.changed(connection, change, atoms);
        },
        (error) => {
          if (this.watching !== null) {
            this.watching = null;
            // Nothing tells of their end any more.
            this.opened.clear();
            this.modals.clear();
            this.coming.clear();
            this.warn(error, 'the windows of the display are watched no more');
          }
        },
      );
      await connection.sync();
      this.watching = connection;
    } catch (error) {
      opened?.close();
      this.warn(error, 'the windows of the display could not be watched');
    } finally {
      clearTimeout(timer);
    }
  }

  /** Watches no more. */
  end(): void {
    const connection = this.watching;
    this.watching = null;
    connection?.close();
  }

  /** Whether the display's word on the open tab's window is known at all: without it {@link WindowFocus.keys} says `true`. */
  get watched(): boolean {
    return this.watching !== null && this.window !== null;
  }

  /** Whether a window that a page opened is there, behind the open tab's or in front of it. */
  get beside(): boolean {
    return this.opened.size > 0;
  }

  /**
   * How many windows were made since the watch began, menus and lists aside:
   * it grows at once as the display tells of one, 76 ms and more before it is
   * shown. From about then on the browser gives a key to that window, or to
   * none, whichever window the display gives it to (measured): no key is to
   * go out until {@link WindowFocus.keys} says that they are the page's again (F282).
   */
  get comings(): number {
    return this.came.length;
  }

  /** When the window after the first `nth` of {@link WindowFocus.comings} was made. */
  cameAt(nth: number): number | undefined {
    return this.came[nth];
  }

  /** Whether a window that was made is yet to be shown, or to be given the focus. */
  get awaited(): boolean {
    const now = performance.now();
    return [...this.coming.values()].some((until) => now < until);
  }

  /**
   * Whether the display's keys are the open tab's window's: it has the
   * focus, or is {@link WindowFocus.withheld} from it, and no other is on its
   * way. `true` where nothing is watched, `false` where the display does not say.
   */
  async keys(): Promise<boolean> {
    const connection = this.watching;
    if (connection === null || this.window === null) {
      return true;
    }
    if (this.awaited) {
      return false;
    }
    const own = connection.inputFocus().then(
      (focus) => focus === this.window,
      () => false,
    );
    const has = await Promise.race([own, sleep(FOCUS_ASK_MS).then(() => false)]);
    return (has || (await this.withheld())) && !this.awaited;
  }

  /**
   * Whether a modal dialog of the browser's keeps the open tab's window from
   * input: a window manager gives that window no focus while it is open, and
   * its page hears of none (F282).
   */
  get held(): boolean {
    return this.window !== null && this.holds(this.window);
  }

  /** Whether a modal dialog that is open keeps this window from input. */
  private holds(window: number): boolean {
    return [...this.modals.values()].includes(window);
  }

  /**
   * Whether a modal dialog is all that keeps the open tab from the keys: it
   * is {@link WindowFocus.held}, and no window has the focus. Where another
   * one took it, a page's popup say, a flow's text would go there; where it
   * is the pointer's or the root's, to the window under the pointer. `false`
   * too where the display does not say.
   */
  async withheld(): Promise<boolean> {
    const connection = this.watching;
    if (connection === null || !this.held) {
      return false;
    }
    const none = connection.inputFocus().then(
      (focus) => focus === 0,
      () => false,
    );
    return (await Promise.race([none, sleep(FOCUS_ASK_MS).then(() => false)])) && this.held;
  }

  /**
   * Whether the browser greyed out the whole of the open tab's window, as it
   * does under a message of its own that is of no page (F389). What a page
   * brings up, such as the choice of an app for a `mailto:` link, greys out
   * the page alone. The tabs have something bright else: what is behind
   * them, or what is written on them where that is dark. `false` where the
   * display does not say, or shows nothing there.
   */
  async greyed(): Promise<boolean> {
    const connection = this.watching;
    if (connection === null || this.window === null) {
      return false;
    }
    const top = await Promise.race([
      connection.topOf(this.window, TAB_ROWS).catch(() => null),
      sleep(FOCUS_ASK_MS).then(() => null),
    ]);
    const most = top?.reduce((so, value, at) => (at % 4 === 3 ? so : Math.max(so, value)), 0) ?? 0;
    return most > 0 && most < GREYED_MOST;
  }

  /**
   * Gives the modal dialog that keeps the open tab's window from input the
   * keyboard focus, as a window manager does, for the key that closes it
   * (F292). Whether it has it now. As it goes, the open tab's window has it
   * back; where it stays, {@link WindowFocus.takeKeys} is to follow.
   */
  async giveKeys(): Promise<boolean> {
    const connection = this.watching;
    // The latest: one dialog may open another.
    const dialog = [...this.modals].filter(([, blocked]) => blocked === this.window).at(-1)?.[0];
    if (connection === null || dialog === undefined) {
      return false;
    }
    const given = (async () => {
      connection.setInputFocus(dialog, 'none');
      await connection.sync();
      return (await connection.inputFocus()) === dialog;
    })().catch(() => false);
    return (
      (await Promise.race([given, sleep(FOCUS_ASK_MS).then(() => false)])) &&
      this.modals.has(dialog)
    );
  }

  /**
   * Takes the keys from a dialog that was given them and is still open: no
   * window has them then, as before.
   */
  async takeKeys(): Promise<void> {
    const connection = this.watching;
    if (connection === null || !this.held) {
      return;
    }
    connection.setInputFocus(0, 'none');
    await Promise.race([connection.sync().catch(() => undefined), sleep(FOCUS_ASK_MS)]);
    // It may have gone meanwhile, and the open tab's window had the focus already.
    if (!this.holdsNow()) {
      await this.activate();
    }
  }

  /** {@link WindowFocus.held}, asked again after a wait. */
  private holdsNow(): boolean {
    return this.held;
  }

  private async changed(
    connection: X11Connection,
    change: WindowChange,
    atoms: Atoms,
  ): Promise<void> {
    try {
      if (change.kind === 'created') {
        if (!change.overrideRedirect) {
          this.came.push(performance.now());
          this.coming.set(change.window, performance.now() + COMING_MS);
        }
        return;
      }
      if (change.kind === 'shown') {
        if (change.overrideRedirect || change.window === this.window) {
          return;
        }
        if ((this.coming.get(change.window) ?? 0) <= performance.now()) {
          // Made before the watch began, or longer ago than a window is waited for.
          this.came.push(performance.now());
          this.coming.set(change.window, performance.now() + COMING_MS);
        }
        const { focused, dialog, blocks } = await wantsOf(connection, change.window, atoms);
        // A modal one keeps its window from input also where it asks for no focus.
        if ((!focused && blocks === null) || change.window === this.window) {
          return;
        }
        if (blocks !== null) {
          this.modals.set(change.window, blocks);
        } else if (!dialog) {
          this.opened.add(change.window);
        }
        // As it goes, the focus goes to none, not to the window under the
        // pointer: that is most often the open tab's, which would have it,
        // lose it and have it again as it is given it, and its page would
        // hear all of that (measured). A modal dialog keeps the keys from
        // the page, and must not have them itself: a flow's text and its
        // Enter would choose a file. No window has them while it is open.
        // One of another window, a tab's before, takes nothing from this one.
        if (blocks === null) {
          connection.setInputFocus(change.window, 'none');
        } else if (blocks === this.window) {
          // The page's window comes above it at once: a click on its way to
          // the page would land in the dialog.
          const holds = () => this.holds(blocks);
          let raised = false;
          for (let nth = 0; nth < HELD_LOOKS && holds() && !raised; nth += 1) {
            // Not where the window it was to come above went meanwhile.
            raised = await activateWindowOn(connection, blocks, holds);
          }
        } else if ((await connection.inputFocus()) === blocks) {
          connection.setInputFocus(0, 'none');
        }
        await connection.sync().catch(() => undefined);
        this.coming.delete(change.window);
        // It may have gone before that, and been told of as gone already.
        const there = await connection.windowState(change.window).then(
          (state) => state.viewable,
          () => false,
        );
        if (!there) {
          await this.gone(connection, change.window);
        }
        return;
      }
      await this.gone(connection, change.window);
    } catch {
      // The window went before anything could be read of it; or the
      // connection ended, which is said once where it ends. Nothing would
      // tell of its end any more.
      this.opened.delete(change.window);
      this.modals.delete(change.window);
    } finally {
      if (change.kind !== 'created') {
        this.coming.delete(change.window);
      }
    }
  }

  /** Gives the focus back to the open tab's window where the one that went leaves it to none. */
  private async gone(connection: X11Connection, window: number): Promise<void> {
    this.opened.delete(window);
    this.modals.delete(window);
    if (this.starting) {
      // The next window that is shown has it.
      return;
    }
    // One restore at a time. An answer of the display's may be older than
    // the window's end just heard: the one that runs looks once more.
    this.again = true;
    if (this.restoring) {
      return;
    }
    this.restoring = true;
    try {
      for (let nth = 0; this.again; nth += 1) {
        if (nth >= RESTORES) {
          // Windows come and go all the time: not given up, but not at full speed.
          await sleep(LOOK_MS);
        }
        this.again = false;
        if (this.held) {
          // No window is to have the keys, the one under the pointer neither.
          if (await this.nobody(connection)) {
            connection.setInputFocus(0, 'none');
            await connection.sync();
          }
          continue;
        }
        // Whatever was meant to have the focus: where no window has it, the
        // one that just went had, and the open tab's is next.
        if (await this.nobodyHas(connection)) {
          // None to be had: only a window that went meanwhile is a reason to look again.
          this.again = (await this.activate()) !== null || this.goneSince();
        }
      }
    } finally {
      this.restoring = false;
    }
  }

  /** Whether a window went while the focus was being given back. */
  private goneSince(): boolean {
    return this.again;
  }

  /**
   * Whether no window has the focus and the open tab's may: the focus is
   * none (0), the pointer's (1) or the root's, to which a window's may fall.
   */
  private async nobodyHas(connection: X11Connection): Promise<boolean> {
    return (await this.nobody(connection)) && this.watching === connection && !this.held;
  }

  /** Whether the focus is no window's. */
  private async nobody(connection: X11Connection): Promise<boolean> {
    const focus = await connection.inputFocus();
    return focus <= 1 || focus === connection.setup.root;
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
      this.opened.delete(window);
    } catch (error) {
      this.warn(error, 'the window of the fresh tab could not be found');
    }
  }

  /**
   * Raises the open tab's window and gives it the keyboard focus. Where it
   * is not known, or went, the largest window shown takes its place, as at
   * a launch, waited for up to `withinMs`. Returns the window that has the
   * focus; `null` when none could be given it, or where a modal dialog
   * keeps the open tab's from it: that one is raised only, above the
   * dialog too, so that no click meant for the page chooses a file.
   */
  async activate(withinMs = 500): Promise<number | null> {
    const holds = (window: number) => this.holds(window);
    const known = this.window;
    try {
      const window = await onDisplay(this.display, withinMs, async (connection, until) => {
        if (known !== null && (await activateWindowOn(connection, known, () => holds(known)))) {
          return known;
        }
        return focusTopWindowOn(connection, until - Date.now(), holds);
      });
      if (window === null) {
        this.none(null, 'no window was shown to give the keyboard focus');
        return null;
      }
      this.without = false;
      if (this.starting) {
        // The browser's own, as it started.
        this.opened.clear();
        this.coming.clear();
      }
      if (window !== known) {
        if (known !== null) {
          this.log.warn(
            { display: this.display, window, gone: known },
            "the open tab's window went: the largest window shown has the keyboard focus",
          );
        }
        this.window = window;
        this.opened.delete(window);
      }
      return holds(window) ? null : window;
    } catch (error) {
      this.none(error, 'the keyboard focus could not be given to a window');
      return null;
    } finally {
      this.starting = false;
    }
  }

  /**
   * Takes the keyboard focus from the open tab's window for so many
   * milliseconds and gives it back, as a person does who goes to another
   * window for a moment: the browser then finds anew which of its pages has
   * it (F668). Nothing is done where that window has not the keys alone. One
   * that opens meanwhile keeps the focus it is given.
   *
   * @returns whether the keys are the window's again; `false` where nothing was done.
   */
  async leave(ms: number): Promise<boolean> {
    const connection = this.watching;
    if (connection === null || !this.alone() || !(await this.keys()) || !this.alone()) {
      return false;
    }
    connection.setInputFocus(0, 'none');
    await sleep(ms);
    // Whoever cannot be asked has nothing to say against it: the window must not stay without.
    if (this.alone() && (await this.nobody(connection).catch(() => true))) {
      await this.activate();
    }
    return this.keys();
  }

  /** Whether the open tab's window is known, and no other is there or on its way. */
  private alone(): boolean {
    return this.window !== null && !this.beside && !this.held && !this.awaited;
  }

  /** Says that no window has the focus, once until one has it again: a browser that crashed has none to give. */
  private none(error: unknown, message: string): void {
    if (!this.without) {
      this.without = true;
      this.warn(error ?? new Error('none was shown in time'), message);
    }
  }

  private warn(error: unknown, message: string): void {
    this.log.warn(
      { display: this.display, error: error instanceof Error ? error.message : String(error) },
      message,
    );
  }
}
