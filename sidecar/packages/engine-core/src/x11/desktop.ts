import {
  X11Connection,
  type ClientMessage,
  type Geometry,
  type WindowChange,
} from './connection.js';

/** Predefined atoms of the X protocol. */
const ATOM = { atom: 4, cardinal: 6, window: 33 } as const;

/** A rectangle of the screen in pixels. */
export interface WorkArea {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

const cardinals = (values: readonly number[]): Buffer => {
  const data = Buffer.alloc(values.length * 4);
  values.forEach((value, index) => data.writeUInt32LE(value >>> 0, index * 4));
  return data;
};

/** What every display says of its desktop. */
const HINTS = [
  '_NET_SUPPORTING_WM_CHECK',
  '_NET_WM_NAME',
  '_NET_SUPPORTED',
  '_NET_WM_STATE',
  '_NET_WM_STATE_FULLSCREEN',
] as const;

/** What one with a work area says besides. */
const AREA_HINTS = [
  '_NET_WORKAREA',
  '_NET_NUMBER_OF_DESKTOPS',
  '_NET_CURRENT_DESKTOP',
  '_NET_DESKTOP_GEOMETRY',
  '_NET_DESKTOP_VIEWPORT',
] as const;

type Name = (typeof HINTS)[number] | (typeof AREA_HINTS)[number] | 'UTF8_STRING';

/** What a client asks to be done with a state of its window (`_NET_WM_STATE`): 0 takes it away, 1 gives it, 2 turns it round. */
const STATE = { remove: 0, toggle: 2 } as const;

/**
 * Gives a window the whole screen when its program asks for it, and its own
 * place and size back afterwards, as a window manager does: a browser does
 * not do that itself on this system. Where the desktop has a bar at the top,
 * a window that comes up behind it is moved below it. Nothing else about a
 * window is touched, its place among the others and the keyboard's focus
 * least of all.
 */
class WindowPlaces {
  /** Where the windows that have the whole screen were before. */
  private readonly places = new Map<number, Geometry>();
  /** One request at a time: a window may ask for the way back before the way there is done. */
  private last: Promise<void> = Promise.resolve();

  constructor(
    private readonly connection: X11Connection,
    private readonly state: number,
    private readonly fullscreen: number,
    private readonly top: number,
  ) {}

  /**
   * Moves a window that comes up behind the bar below it: as it is made, so
   * that it is there before a page in it can read where it is, and as it is
   * shown, for a program that placed it in between.
   */
  came({ window, overrideRedirect }: WindowChange): void {
    if (this.top === 0 || overrideRedirect) {
      return;
    }
    this.next(async () => {
      // One that has the whole screen is shown again where it is.
      if (this.places.has(window) || (await this.connection.geometryOf(window)).y >= this.top) {
        return;
      }
      this.connection.moveWindowTo(window, this.top);
      await this.connection.sync();
    });
  }

  /** Answers what a client asks for; anything but this state is left alone. */
  asked({ window, type, data }: ClientMessage): void {
    const [action, first, second] = data;
    if (type === this.state && (first === this.fullscreen || second === this.fullscreen)) {
      this.next(() => this.answer(window, action));
    }
  }

  /** Forgets a window that was destroyed: its number may be another's one day. One that is only hidden keeps its place. */
  gone(window: number): void {
    this.next(() => {
      this.places.delete(window);
      return Promise.resolve();
    });
  }

  private next(work: () => Promise<void>): void {
    // A window may go at any time: what it asked for is nobody's then.
    this.last = this.last.then(work).catch(() => undefined);
  }

  private async answer(window: number, action: number | undefined): Promise<void> {
    const { connection } = this;
    const states = await connection.property(window, this.state);
    const before = this.places.get(window);
    // A program may have dropped the state itself while its window was hidden.
    const isWhole = before !== undefined && states.includes(this.fullscreen);
    const whole = action === STATE.toggle ? !isWhole : action !== STATE.remove;
    if (whole ? isWhole : before === undefined) {
      return;
    }
    const { width, height } = connection.setup;
    const now = await connection.geometryOf(window);
    const covers = now.x === 0 && now.y === 0 && now.width === width && now.height === height;
    // Where it is the whole screen still, the way back is to where it was before that.
    const place = before !== undefined && (!whole || covers) ? before : now;
    // The state first, as the program reads it when it hears of its new size.
    connection.changeProperty(
      window,
      this.state,
      ATOM.atom,
      32,
      cardinals([
        ...states.filter((state) => state !== this.fullscreen),
        ...(whole ? [this.fullscreen] : []),
      ]),
    );
    if (whole) {
      connection.placeWindow(window, { x: 0, y: 0, width, height });
      this.places.set(window, place);
    } else {
      connection.placeWindow(window, place);
      this.places.delete(window);
    }
    await connection.sync();
  }
}

/**
 * Does for the clients of a display what a browser needs of a
 * desktop, for as long as the returned connection is open:
 *
 * - It tells them which part of the screen is free for windows, the way a
 *   desktop with a panel or a taskbar does (the `_NET_WORKAREA` hint of the
 *   window manager specification). A bare X server has no such hint, and a
 *   browser on it reports a work area equal to the screen:
 *   `screen.availHeight === screen.height`, which a desktop with a panel
 *   never shows. With `area` `null` nothing is said of it.
 * - It gives a window the whole screen when it asks ({@link WindowPlaces}),
 *   and says that it does: Firefox asks no desktop that does not say so.
 * - It keeps the windows below a bar of `top` pixels, 0 for none. Nothing is
 *   said of that bar: a browser may know it by itself.
 *
 * Nothing here manages windows otherwise.
 */
export async function announceDesktop(
  display: string,
  area: WorkArea | null,
  top = 0,
): Promise<{ close(): void }> {
  const connection = await X11Connection.connect(display);
  try {
    const { root, width, height } = connection.setup;
    const hints: readonly Name[] = area === null ? HINTS : [...HINTS, ...AREA_HINTS];
    const atoms = new Map<Name, number>();
    for (const name of [...hints, 'UTF8_STRING'] as const) {
      atoms.set(name, await connection.internAtom(name));
    }
    const atom = (name: Name) => atoms.get(name) ?? 0;
    // Before it is announced: who reads that may ask at once.
    const places = new WindowPlaces(
      connection,
      atom('_NET_WM_STATE'),
      atom('_NET_WM_STATE_FULLSCREEN'),
      top,
    );
    connection.watchWindows(
      (change) => {
        if (change.kind === 'gone') {
          places.gone(change.window);
        } else if (change.kind !== 'hidden') {
          places.came(change);
        }
      },
      () => undefined,
      (message) => {
        places.asked(message);
      },
    );
    const check = connection.createHiddenWindow();
    for (const window of [root, check]) {
      connection.changeProperty(
        window,
        atom('_NET_SUPPORTING_WM_CHECK'),
        ATOM.window,
        32,
        cardinals([check]),
      );
    }
    connection.changeProperty(
      check,
      atom('_NET_WM_NAME'),
      atom('UTF8_STRING'),
      8,
      Buffer.from('kage', 'utf8'),
    );
    connection.changeProperty(
      root,
      atom('_NET_SUPPORTED'),
      ATOM.atom,
      32,
      cardinals(hints.map((name) => atom(name))),
    );
    if (area !== null) {
      const set = (name: Name, values: readonly number[]) => {
        connection.changeProperty(root, atom(name), ATOM.cardinal, 32, cardinals(values));
      };
      set('_NET_NUMBER_OF_DESKTOPS', [1]);
      set('_NET_CURRENT_DESKTOP', [0]);
      set('_NET_DESKTOP_GEOMETRY', [width, height]);
      set('_NET_DESKTOP_VIEWPORT', [0, 0]);
      set('_NET_WORKAREA', [area.x, area.y, area.width, area.height]);
    }
    await connection.sync();
    return {
      close: () => {
        connection.close();
      },
    };
  } catch (error) {
    connection.close();
    throw error;
  }
}
