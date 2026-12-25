import type { InputDevice, KeyLevels, Lending, Point, PointerButton } from '../behavior/device.js';
import { InputCovered } from '../behavior/device.js';
import type { InTheWay } from '../behavior/close-by-hand.js';
import { X11Connection, X11Error } from './connection.js';
import type { X11Input } from './input.js';

/** Whether an error is the server's refusal of one request (a window that went), not a broken connection. */
const refused = (error: unknown) => error instanceof X11Error && error.code !== null;

/** The key a person closes the window with who chooses no file. */
const CLOSING_KEY = 'Escape';

/** Half the height of the row at the window's foot, whose left side is empty, in pixels. */
const FOOT_PX = 23;

/** How a button that went down in the window is taken off what it is on: in so many moves, so far apart. */
const ASIDE_MOVES = 6;
const ASIDE_REST_MS = 9;
/** How often it is taken on to another place, where the windows under it change meanwhile. */
const ASIDE_WAYS = 4;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * The browser's own window in which a file is chosen, as the display shows
 * it: a dialog that is modal, which no menu, list or tooltip is. Every
 * question goes to the display at once, so that the answer is of now.
 */
export class FileWindow {
  private constructor(
    private readonly connection: X11Connection,
    private readonly atoms: {
      readonly type: number;
      readonly dialog: number;
      readonly state: number;
      readonly modal: number;
    },
  ) {}

  static async on(display: string): Promise<FileWindow> {
    const connection = await X11Connection.connect(display);
    try {
      const [type, dialog, state, modal] = await Promise.all([
        connection.internAtom('_NET_WM_WINDOW_TYPE'),
        connection.internAtom('_NET_WM_WINDOW_TYPE_DIALOG'),
        connection.internAtom('_NET_WM_STATE'),
        connection.internAtom('_NET_WM_STATE_MODAL'),
      ]);
      return new FileWindow(connection, { type, dialog, state, modal });
    } catch (error) {
      connection.close();
      throw error;
    }
  }

  /** The place and size of a window that is one, and shown; `null` of any other. */
  private async placeOf(window: number) {
    const { connection, atoms } = this;
    try {
      const [types, states] = await Promise.all([
        connection.property(window, atoms.type),
        connection.property(window, atoms.state),
      ]);
      if (types[0] !== atoms.dialog || !states.includes(atoms.modal)) {
        return null;
      }
      const place = await connection.windowState(window);
      return place.viewable ? place : null;
    } catch (error) {
      if (refused(error)) {
        return null;
      }
      throw error;
    }
  }

  /** The one on top of the display; `null` where none is shown. */
  private async latest(): Promise<number | null> {
    const windows = await this.connection.queryTree(this.connection.setup.root);
    const places = await Promise.all(windows.map((window) => this.placeOf(window)));
    return windows.filter((_window, nth) => places[nth] !== null).at(-1) ?? null;
  }

  /**
   * Where on the screen there is nothing to press in a window that is one:
   * at its foot, left of its buttons. `null` for any other window.
   */
  async emptySpot(window: number): Promise<Point | null> {
    const place = await this.placeOf(window);
    return (
      place && {
        x: place.x + Math.round(place.width / 4),
        y: place.y + place.height - FOOT_PX,
      }
    );
  }

  async shown(): Promise<boolean> {
    return (await this.latest()) !== null;
  }

  /** Whether it has the keys, which it is given where it has not. */
  async takesKeys(): Promise<boolean> {
    const { connection } = this;
    const window = await this.latest();
    if (window === null) {
      return false;
    }
    try {
      if (await this.holdsFocus(window)) {
        return true;
      }
      connection.setInputFocus(window);
      await connection.sync();
      return await this.holdsFocus(window);
    } catch (error) {
      if (refused(error)) {
        return false;
      }
      throw error;
    }
  }

  /** Whether the keys go to a window or to one inside it. */
  private async holdsFocus(window: number): Promise<boolean> {
    const focus = await this.connection.inputFocus();
    return focus === window || (await this.connection.queryTree(window)).includes(focus);
  }

  close(): void {
    this.connection.close();
  }
}

/** Who is told of every click of the left button, around its press and its release. Nothing here may fail. */
export interface Clicks {
  before(): Promise<void>;
  pressed(): void;
  beforeRelease(): Promise<void>;
  released(): void;
}

/**
 * The input device of a display on which the browser may open its window to
 * choose a file in: while that is shown, no button, no key and no notch of
 * the wheel goes out ({@link InputCovered}), but for the one key that closes
 * it. The display is asked right before each. A button that goes down in one
 * that opens at that very moment is not let go where it went down: a button
 * of the window acts as it is let go.
 */
export class InputBesideFileWindow implements InputDevice {
  /** Set once the window has the keys, for the next key alone. */
  private closing = false;
  /** Of the button that is down: the window it went down in where that is one, or `null`. */
  private into: Promise<number | null> = Promise.resolve(null);

  constructor(
    private readonly device: InputDevice & Pick<X11Input, 'windowUnderPointer'>,
    private readonly window: Pick<FileWindow, 'shown' | 'takesKeys' | 'emptySpot' | 'close'>,
    /** Waited for before the display is asked, so that nothing lies between its answer and the press. */
    private readonly clicks: Clicks | null = null,
  ) {}

  readonly inTheWay: InTheWay = {
    shown: () => this.window.shown(),
    ready: async () => (this.closing = await this.window.takesKeys()),
    key: CLOSING_KEY,
  };

  get screen(): { readonly width: number; readonly height: number } {
    return this.device.screen;
  }

  private async uncovered(what: string): Promise<void> {
    if (await this.window.shown()) {
      throw new InputCovered(`${what} was not made: a window to choose a file in is open`);
    }
  }

  pointerPosition(): Promise<Point> {
    return this.device.pointerPosition();
  }

  pointerMove(x: number, y: number): Promise<void> {
    return this.device.pointerMove(x, y);
  }

  async buttonDown(button: PointerButton, covered?: () => boolean): Promise<void> {
    const clicks = button === 'left' ? this.clicks : null;
    await clicks?.before();
    await this.uncovered('a button press');
    const pressed = this.device.buttonDown(button, covered);
    // Nothing is waited for before this. The answer comes while the button is held.
    this.into = this.device
      .windowUnderPointer()
      .then(async (window) => ((await this.window.emptySpot(window)) === null ? null : window));
    this.into.catch(() => undefined);
    await pressed;
    clicks?.pressed();
  }

  /**
   * Lets a button go.
   *
   * @throws InputCovered where it had gone down in the window: it was let go
   *   beside what it was on, and the pointer is back where it was.
   */
  async buttonUp(button: PointerButton): Promise<void> {
    const { device } = this;
    const clicks = button === 'left' ? this.clicks : null;
    await clicks?.beforeRelease();
    const into = await this.into;
    this.into = Promise.resolve(null);
    if (into === null) {
      await device.buttonUp(button);
      clicks?.released();
      return;
    }
    const from = await device.pointerPosition();
    let at = from;
    for (let way = 0; way < ASIDE_WAYS; way += 1) {
      // Asked anew before it is let go: a window may have come above, or gone.
      const spot = await this.besideWhatIsAt(into);
      if (spot === null || (spot.x === at.x && spot.y === at.y)) {
        break;
      }
      await this.takeAside(at, spot);
      at = spot;
    }
    await device.buttonUp(button);
    clicks?.released();
    await device.pointerMove(from.x, from.y);
    await device.flush();
    throw new InputCovered('a button press went to a window to choose a file in, and did nothing');
  }

  /**
   * Where to let go what went down in a window: in the one the pointer is
   * over now where that is one, in its own otherwise. `null` where both are
   * gone.
   */
  private async besideWhatIsAt(own: number): Promise<Point | null> {
    const { window } = this;
    return (
      (await window.emptySpot(await this.device.windowUnderPointer())) ??
      (await window.emptySpot(own))
    );
  }

  private async takeAside(from: Point, to: Point): Promise<void> {
    for (let nth = 1; nth <= ASIDE_MOVES; nth += 1) {
      const share = nth / ASIDE_MOVES;
      await this.device.pointerMove(
        from.x + (to.x - from.x) * share,
        from.y + (to.y - from.y) * share,
      );
      await sleep(ASIDE_REST_MS);
    }
  }

  async wheelNotch(direction: 'up' | 'down' | 'left' | 'right'): Promise<void> {
    await this.uncovered('a wheel notch');
    await this.device.wheelNotch(direction);
  }

  levelsOf(key: string): KeyLevels {
    return this.device.levelsOf(key);
  }

  prepare(text: string): Promise<Lending> {
    return this.device.prepare(text);
  }

  unprepare(lending: Lending): Promise<void> {
    return this.device.unprepare(lending);
  }

  async keyDown(key: string, covered?: () => boolean): Promise<void> {
    const closing = this.closing && key === CLOSING_KEY;
    this.closing = false;
    if (!closing) {
      await this.uncovered('a key press');
    } else if (!(await this.window.takesKeys())) {
      throw new InputCovered(
        'the window to choose a file in was gone before the key that closes it',
      );
    }
    await this.device.keyDown(key, covered);
  }

  keyUp(key: string): Promise<void> {
    return this.device.keyUp(key);
  }

  flush(): Promise<void> {
    return this.device.flush();
  }

  async close(): Promise<void> {
    this.window.close();
    await this.device.close();
  }
}
