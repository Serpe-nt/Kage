import net from 'node:net';

/**
 * A minimal client of the X11 core protocol, written for one purpose: the
 * behavior engine sends its mouse and keyboard input to a persona's own X
 * display as a device would (the XTEST extension), so a browser receives it
 * through the same path as input from hardware (spec §10.4).
 *
 * It speaks only what that needs: the connection setup, a handful of core
 * requests and extension requests by opcode. It talks to the local Unix
 * socket of an Xvfb the sidecar started itself, which accepts local clients
 * without a cookie. Byte order is little-endian throughout.
 */

/** The X server refused a request, or the connection broke. */
export class X11Error extends Error {
  override readonly name = 'X11Error';

  constructor(
    message: string,
    /** The protocol's error code, when the server sent one. */
    readonly code: number | null = null,
  ) {
    super(message);
  }
}

/** What the server says about itself when a client connects. */
export interface X11Setup {
  /** The root window of the first screen. */
  readonly root: number;
  /** Size of the first screen in pixels. */
  readonly width: number;
  readonly height: number;
  /** Range of key codes the server uses. */
  readonly minKeycode: number;
  readonly maxKeycode: number;
  readonly resourceIdBase: number;
  readonly resourceIdMask: number;
}

/** Core request opcodes this client uses. */
export const OPCODE = {
  createWindow: 1,
  changeWindowAttributes: 2,
  getWindowAttributes: 3,
  configureWindow: 12,
  getGeometry: 14,
  queryTree: 15,
  internAtom: 16,
  changeProperty: 18,
  getProperty: 20,
  queryPointer: 38,
  setInputFocus: 42,
  getInputFocus: 43,
  getImage: 73,
  queryExtension: 98,
  changeKeyboardMapping: 100,
  getKeyboardMapping: 101,
} as const;

/** What the server tells of a window directly below the root. */
export interface WindowChange {
  /** `created` as it is made, not shown yet; `shown` as it is mapped; `hidden` as it is unmapped; `gone` as it is destroyed. */
  readonly kind: 'created' | 'shown' | 'hidden' | 'gone';
  readonly window: number;
  /** A menu, a tooltip or a drop-down list: a window manager never focuses one. Told as it is created and as it is shown. */
  readonly overrideRedirect: boolean;
}

/** What a client asks of the desktop about a window directly below the root (a `ClientMessage` event). */
export interface ClientMessage {
  readonly window: number;
  /** What is asked, by the number of its name. */
  readonly type: number;
  readonly data: readonly number[];
}

/** Where a window is on the screen, and its size, in pixels. */
export interface Geometry {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

interface Pending {
  readonly sequence: number;
  readonly resolve: (reply: Buffer) => void;
  readonly reject: (error: Error) => void;
}

const pad4 = (length: number) => (4 - (length % 4)) % 4;

/** The Unix socket of a display name such as `:100` or `:100.0`. */
export function socketPathOf(display: string): string {
  const match = /^:(\d+)(?:\.\d+)?$/.exec(display);
  if (match?.[1] === undefined) {
    throw new X11Error(`not a local display name: ${JSON.stringify(display)}`);
  }
  return `/tmp/.X11-unix/X${match[1]}`;
}

/**
 * Reads the server's answer to the connection setup.
 *
 * @returns the setup, or `null` while the answer is incomplete.
 * @throws {X11Error} when the server refused the connection.
 */
export function parseSetup(data: Buffer): { setup: X11Setup; consumed: number } | null {
  if (data.length < 8) {
    return null;
  }
  const total = 8 + data.readUInt16LE(6) * 4;
  if (data.length < total) {
    return null;
  }
  if (data[0] !== 1) {
    const reason = data.toString('latin1', 8, 8 + (data[1] ?? 0));
    throw new X11Error(`the X server refused the connection: ${reason || 'no reason given'}`);
  }
  const vendorLength = data.readUInt16LE(24);
  const formats = data[29] ?? 0;
  // The first screen follows the fixed part, the vendor string and the
  // pixmap formats (8 bytes each).
  const screen = 40 + vendorLength + pad4(vendorLength) + formats * 8;
  if (total < screen + 24) {
    throw new X11Error('the X server described no screen');
  }
  return {
    consumed: total,
    setup: {
      resourceIdBase: data.readUInt32LE(12),
      resourceIdMask: data.readUInt32LE(16),
      minKeycode: data[34] ?? 8,
      maxKeycode: data[35] ?? 255,
      root: data.readUInt32LE(screen),
      width: data.readUInt16LE(screen + 20),
      height: data.readUInt16LE(screen + 22),
    },
  };
}

/** An open connection to an X server. */
export class X11Connection {
  private buffer: Buffer = Buffer.alloc(0);
  private sequence = 0;
  private resources = 0;
  private closed = false;
  private onWindow: ((change: WindowChange) => void) | null = null;
  private onMessage: ((message: ClientMessage) => void) | null = null;
  private onEnd: ((error: X11Error) => void) | null = null;
  private readonly pending: Pending[] = [];
  /** Errors of requests that have no reply; `sync` reports the first one. */
  private readonly unclaimed: X11Error[] = [];

  private constructor(
    private readonly socket: net.Socket,
    readonly setup: X11Setup,
    rest: Buffer,
  ) {
    socket.on('data', (chunk: Buffer) => {
      this.receive(chunk);
    });
    socket.on('close', () => {
      this.fail(new X11Error('the X server closed the connection'));
    });
    socket.on('error', (error) => {
      this.fail(new X11Error(`the connection to the X server failed: ${error.message}`));
    });
    this.receive(rest);
  }

  /**
   * Connects to a local display.
   *
   * @throws {X11Error} when the display does not exist, refuses, or does not answer in time.
   */
  static connect(display: string, timeoutMs = 5000): Promise<X11Connection> {
    const path = socketPathOf(display);
    return new Promise((resolve, reject) => {
      const socket = net.createConnection({ path });
      let received: Buffer = Buffer.alloc(0);
      const timer = setTimeout(() => {
        socket.destroy();
        reject(new X11Error(`the X server at ${display} did not answer within ${timeoutMs} ms`));
      }, timeoutMs);
      const onError = (error: Error) => {
        clearTimeout(timer);
        reject(new X11Error(`cannot connect to the X server at ${display}: ${error.message}`));
      };
      const onData = (chunk: Buffer) => {
        received = Buffer.concat([received, chunk]);
        try {
          const parsed = parseSetup(received);
          if (parsed === null) {
            return;
          }
          clearTimeout(timer);
          socket.off('data', onData);
          socket.off('error', onError);
          resolve(new X11Connection(socket, parsed.setup, received.subarray(parsed.consumed)));
        } catch (error) {
          clearTimeout(timer);
          socket.destroy();
          reject(error instanceof Error ? error : new X11Error(String(error)));
        }
      };
      socket.once('error', onError);
      socket.on('data', onData);
      socket.once('connect', () => {
        // Little-endian client, protocol 11.0, no authorization.
        const hello = Buffer.alloc(12);
        hello[0] = 0x6c;
        hello.writeUInt16LE(11, 2);
        socket.write(hello);
      });
    });
  }

  private fail(error: X11Error): void {
    if (this.closed) {
      return;
    }
    this.closed = true;
    for (const waiting of this.pending.splice(0)) {
      waiting.reject(error);
    }
    this.onEnd?.(error);
  }

  private receive(chunk: Buffer): void {
    this.buffer = this.buffer.length === 0 ? chunk : Buffer.concat([this.buffer, chunk]);
    while (this.buffer.length >= 32) {
      const kind = this.buffer[0] ?? 0;
      // Replies and generic events carry more than the fixed 32 bytes.
      const extra = kind === 1 || (kind & 0x7f) === 35 ? this.buffer.readUInt32LE(4) * 4 : 0;
      if (this.buffer.length < 32 + extra) {
        return;
      }
      const packet = this.buffer.subarray(0, 32 + extra);
      this.buffer = this.buffer.subarray(32 + extra);
      if (kind === 1) {
        this.settle(packet.readUInt16LE(2), (waiting) => {
          waiting.resolve(packet);
        });
      } else if (kind === 0) {
        const error = new X11Error(
          `the X server answered error ${packet[1] ?? 0} to request ${packet[10] ?? 0}.${packet.readUInt16LE(8)}`,
          packet[1] ?? 0,
        );
        if (
          !this.settle(packet.readUInt16LE(2), (waiting) => {
            waiting.reject(error);
          })
        ) {
          this.unclaimed.push(error);
        }
      } else {
        this.heard(kind & 0x7f, packet);
      }
    }
  }

  /** Tells of a window below the root that came or went, and of what a client asks for one; reads no other event. */
  private heard(kind: number, packet: Buffer): void {
    // ClientMessage (33), of 32-bit units.
    if (kind === 33 && packet[1] === 32) {
      this.onMessage?.({
        window: packet.readUInt32LE(4),
        type: packet.readUInt32LE(8),
        data: [12, 16, 20, 24, 28].map((at) => packet.readUInt32LE(at)),
      });
      return;
    }
    // CreateNotify (16), DestroyNotify (17), UnmapNotify (18), MapNotify (19), of a child of the root.
    if (kind < 16 || kind > 19 || packet.readUInt32LE(4) !== this.setup.root) {
      return;
    }
    this.onWindow?.({
      kind: kind === 16 ? 'created' : kind === 17 ? 'gone' : kind === 18 ? 'hidden' : 'shown',
      window: packet.readUInt32LE(8),
      overrideRedirect: (kind === 19 && packet[12] === 1) || (kind === 16 && packet[22] === 1),
    });
  }

  private settle(sequence: number, apply: (waiting: Pending) => void): boolean {
    const index = this.pending.findIndex((waiting) => (waiting.sequence & 0xffff) === sequence);
    const waiting = index < 0 ? undefined : this.pending.splice(index, 1)[0];
    if (waiting === undefined) {
      return false;
    }
    apply(waiting);
    return true;
  }

  private write(opcode: number, data: number, body: Buffer): number {
    if (this.closed) {
      throw new X11Error('the connection to the X server is closed');
    }
    const padded = body.length + pad4(body.length);
    const packet = Buffer.alloc(4 + padded);
    packet[0] = opcode;
    packet[1] = data;
    packet.writeUInt16LE(packet.length / 4, 2);
    body.copy(packet, 4);
    this.sequence += 1;
    this.socket.write(packet);
    return this.sequence;
  }

  /** Sends a request that has no reply. A refusal shows at the next {@link sync}. */
  send(opcode: number, data: number, body: Buffer = Buffer.alloc(0)): void {
    this.write(opcode, data, body);
  }

  /**
   * Sends a request and waits for its reply.
   *
   * @throws {X11Error} when the server answers with an error or the connection breaks.
   */
  request(opcode: number, data: number, body: Buffer = Buffer.alloc(0)): Promise<Buffer> {
    return new Promise((resolve, reject) => {
      try {
        this.pending.push({ sequence: this.write(opcode, data, body), resolve, reject });
      } catch (error) {
        reject(error instanceof Error ? error : new X11Error(String(error)));
      }
    });
  }

  /**
   * Waits until the server has processed everything sent so far.
   *
   * @throws {X11Error} the first refusal of a request without a reply since the last call.
   */
  async sync(): Promise<void> {
    await this.request(OPCODE.getInputFocus, 0);
    const error = this.unclaimed.shift();
    this.unclaimed.length = 0;
    if (error !== undefined) {
      throw error;
    }
  }

  /** A new resource id for a window this client creates. */
  newResourceId(): number {
    this.resources += 1;
    return (this.setup.resourceIdBase | (this.resources & this.setup.resourceIdMask)) >>> 0;
  }

  /** Looks an extension up; `null` when the server does not have it. */
  async queryExtension(name: string): Promise<{ majorOpcode: number } | null> {
    const text = Buffer.from(name, 'latin1');
    const body = Buffer.alloc(4 + text.length);
    body.writeUInt16LE(text.length, 0);
    text.copy(body, 4);
    const reply = await this.request(OPCODE.queryExtension, 0, body);
    return reply[8] === 1 ? { majorOpcode: reply[9] ?? 0 } : null;
  }

  /** The atom of a name, created when it does not exist. */
  async internAtom(name: string): Promise<number> {
    const text = Buffer.from(name, 'latin1');
    const body = Buffer.alloc(4 + text.length);
    body.writeUInt16LE(text.length, 0);
    text.copy(body, 4);
    return (await this.request(OPCODE.internAtom, 0, body)).readUInt32LE(8);
  }

  /** Replaces a property of a window. `format` is the unit size in bits: 8 or 32. */
  changeProperty(
    window: number,
    property: number,
    type: number,
    format: 8 | 32,
    data: Buffer,
  ): void {
    const body = Buffer.alloc(20 + data.length);
    body.writeUInt32LE(window, 0);
    body.writeUInt32LE(property, 4);
    body.writeUInt32LE(type, 8);
    body[12] = format;
    body.writeUInt32LE(data.length / (format / 8), 16);
    data.copy(body, 20);
    this.send(OPCODE.changeProperty, 0, body);
  }

  /** The first 32-bit units of a property of a window, sixteen at most; empty where it has none. */
  async property(window: number, property: number): Promise<number[]> {
    const body = Buffer.alloc(20);
    body.writeUInt32LE(window, 0);
    body.writeUInt32LE(property, 4);
    // Any type (0), from its start.
    body.writeUInt32LE(16, 16);
    const reply = await this.request(OPCODE.getProperty, 0, body);
    return reply[1] === 32
      ? Array.from({ length: reply.readUInt32LE(16) }, (_unused, index) =>
          reply.readUInt32LE(32 + index * 4),
        )
      : [];
  }

  /** Creates an input-only, never mapped 1x1 window below the root: something to hang properties on. */
  createHiddenWindow(): number {
    const id = this.newResourceId();
    const body = Buffer.alloc(28);
    body.writeUInt32LE(id, 0);
    body.writeUInt32LE(this.setup.root, 4);
    body.writeInt16LE(-10, 8);
    body.writeInt16LE(-10, 10);
    body.writeUInt16LE(1, 12);
    body.writeUInt16LE(1, 14);
    // Border width 0, class InputOnly (2), visual and depth copied from the parent, no attributes.
    body.writeUInt16LE(2, 18);
    this.send(OPCODE.createWindow, 0, body);
    return id;
  }

  /** The children of a window, bottom of the stack first. */
  async queryTree(window: number): Promise<number[]> {
    const body = Buffer.alloc(4);
    body.writeUInt32LE(window, 0);
    const reply = await this.request(OPCODE.queryTree, 0, body);
    const count = reply.readUInt16LE(16);
    return Array.from({ length: count }, (_unused, index) => reply.readUInt32LE(32 + index * 4));
  }

  /**
   * Whether a window is shown and can take input (mapped, viewable and
   * not input-only), and its place and size.
   */
  async windowState(window: number): Promise<{
    readonly viewable: boolean;
    readonly overrideRedirect: boolean;
    readonly x: number;
    readonly y: number;
    readonly width: number;
    readonly height: number;
  }> {
    const body = Buffer.alloc(4);
    body.writeUInt32LE(window, 0);
    const attributes = await this.request(OPCODE.getWindowAttributes, 0, body);
    const { x, y, width, height } = await this.geometryOf(window);
    // Class 1 is InputOutput; map state 2 is Viewable.
    return {
      viewable: attributes.readUInt16LE(12) === 1 && attributes[26] === 2,
      // A menu, a tooltip or a drop-down list: a window manager never focuses one.
      overrideRedirect: attributes[27] === 1,
      x,
      y,
      width,
      height,
    };
  }

  /** Where a window is in its parent, and its size. */
  async geometryOf(window: number): Promise<Geometry> {
    const body = Buffer.alloc(4);
    body.writeUInt32LE(window, 0);
    const reply = await this.request(OPCODE.getGeometry, 0, body);
    return {
      x: reply.readInt16LE(12),
      y: reply.readInt16LE(14),
      width: reply.readUInt16LE(16),
      height: reply.readUInt16LE(18),
    };
  }

  /** Moves a window and gives it a size; its place among the others stays. */
  placeWindow(window: number, { x, y, width, height }: Geometry): void {
    const body = Buffer.alloc(24);
    body.writeUInt32LE(window, 0);
    // X (1), Y (2), Width (4) and Height (8).
    body.writeUInt16LE(0xf, 4);
    body.writeInt32LE(x, 8);
    body.writeInt32LE(y, 12);
    body.writeUInt32LE(width, 16);
    body.writeUInt32LE(height, 20);
    this.send(OPCODE.configureWindow, 0, body);
  }

  /** Moves a window up or down and leaves the rest of its place and its size to its program. */
  moveWindowTo(window: number, y: number): void {
    const body = Buffer.alloc(12);
    body.writeUInt32LE(window, 0);
    // Y (2).
    body.writeUInt16LE(0x2, 4);
    body.writeInt32LE(y, 8);
    this.send(OPCODE.configureWindow, 0, body);
  }

  /**
   * The pixels of the top `rows` of a window over its whole width, four
   * bytes each: the colour's three, in an order of the display's, then one
   * that says nothing.
   */
  async topOf(window: number, rows: number): Promise<Buffer> {
    const { width, height } = await this.windowState(window);
    const body = Buffer.alloc(16);
    body.writeUInt32LE(window, 0);
    body.writeUInt16LE(width, 8);
    body.writeUInt16LE(Math.min(rows, height), 10);
    body.writeUInt32LE(0xffffffff, 12);
    // Format 2 is ZPixmap: pixel by pixel.
    return (await this.request(OPCODE.getImage, 2, body)).subarray(32);
  }

  /**
   * Tells of every window below the root that is made, shown or goes, from now on,
   * and once when the connection ends, by whatever way.
   *
   * @param onMessage told of what clients ask the desktop for. Everybody who watches a display hears it: one of them is to answer.
   */
  watchWindows(
    onWindow: (change: WindowChange) => void,
    onEnd: (error: X11Error) => void,
    onMessage: ((message: ClientMessage) => void) | null = null,
  ): void {
    this.onWindow = onWindow;
    this.onEnd = onEnd;
    this.onMessage = onMessage;
    const body = Buffer.alloc(12);
    body.writeUInt32LE(this.setup.root, 0);
    // The event mask (0x800): SubstructureNotify (0x80000).
    body.writeUInt32LE(0x800, 4);
    body.writeUInt32LE(0x80000, 8);
    this.send(OPCODE.changeWindowAttributes, 0, body);
  }

  /**
   * Gives a window the keyboard focus. When that window goes, the focus goes
   * to the window under the pointer, or to none until it is given again.
   */
  setInputFocus(window: number, revertTo: 'pointer' | 'none' = 'pointer'): void {
    const body = Buffer.alloc(8);
    body.writeUInt32LE(window, 0);
    // Revert to PointerRoot (1) or None (0); time CurrentTime (0).
    this.send(OPCODE.setInputFocus, revertTo === 'pointer' ? 1 : 0, body);
  }

  /**
   * Puts a window on top of its siblings, as a window manager does with the
   * window it activates; with `sibling`, just above that window, so that
   * whatever is above it stays above.
   */
  raiseWindow(window: number, sibling: number | null = null): void {
    const body = Buffer.alloc(sibling === null ? 12 : 16);
    body.writeUInt32LE(window, 0);
    // StackMode (0x40), after Sibling (0x20) where one is named; the values
    // follow in the order of their bits. StackMode's value is Above (0).
    if (sibling === null) {
      body.writeUInt16LE(0x40, 4);
      body.writeUInt32LE(0, 8);
    } else {
      body.writeUInt16LE(0x60, 4);
      body.writeUInt32LE(sibling, 8);
      body.writeUInt32LE(0, 12);
    }
    this.send(OPCODE.configureWindow, 0, body);
  }

  /** The window that has the keyboard focus: 0 for none, 1 for the one under the pointer. */
  async inputFocus(): Promise<number> {
    return (await this.request(OPCODE.getInputFocus, 0)).readUInt32LE(8);
  }

  /** Where the pointer is, in pixels of the root window. */
  async queryPointer(): Promise<{ x: number; y: number }> {
    const body = Buffer.alloc(4);
    body.writeUInt32LE(this.setup.root, 0);
    const reply = await this.request(OPCODE.queryPointer, 0, body);
    return { x: reply.readInt16LE(16), y: reply.readInt16LE(18) };
  }

  /** The window below the root that the pointer is over; 0 where it is over none. */
  async windowUnderPointer(): Promise<number> {
    const body = Buffer.alloc(4);
    body.writeUInt32LE(this.setup.root, 0);
    return (await this.request(OPCODE.queryPointer, 0, body)).readUInt32LE(12);
  }

  /** The key symbols of every key code: one row per code, from `setup.minKeycode` on. */
  async keyboardMapping(): Promise<number[][]> {
    const count = this.setup.maxKeycode - this.setup.minKeycode + 1;
    const body = Buffer.alloc(4);
    body[0] = this.setup.minKeycode;
    body[1] = count;
    const reply = await this.request(OPCODE.getKeyboardMapping, 0, body);
    const perCode = reply[1] ?? 0;
    const rows: number[][] = [];
    for (let code = 0; code < count; code += 1) {
      const row: number[] = [];
      for (let column = 0; column < perCode; column += 1) {
        row.push(reply.readUInt32LE(32 + (code * perCode + column) * 4));
      }
      rows.push(row);
    }
    return rows;
  }

  /** Gives one key code new key symbols. */
  changeKeyboardMapping(keycode: number, keysyms: readonly number[]): void {
    const body = Buffer.alloc(4 + keysyms.length * 4);
    body[0] = keycode;
    body[1] = keysyms.length;
    keysyms.forEach((keysym, index) => body.writeUInt32LE(keysym, 4 + index * 4));
    this.send(OPCODE.changeKeyboardMapping, 1, body);
  }

  /** Closes the connection. Windows this client created go with it. */
  close(): void {
    if (!this.closed) {
      this.fail(new X11Error('the connection to the X server was closed'));
      this.socket.destroy();
    }
  }
}
