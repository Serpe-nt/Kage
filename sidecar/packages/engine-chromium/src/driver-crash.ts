import type { BrowserContext, CDPSession, Page } from 'patchright';

/** A debugger session of the driver's own, as far as it is read here. */
interface DriverSession {
  readonly _crashed: boolean;
  readonly _callbacks: ReadonlyMap<number, unknown>;
  send(method: string, params: object): Promise<unknown>;
  _onMessage(message: { readonly id?: number }): void;
}

/** The driver's own side of a frame, as far as it is read here. */
interface DriverFrame {
  readonly _page: {
    readonly delegate: {
      _sessionForFrame(frame: DriverFrame): { readonly _client: DriverSession };
    };
  };
  _context(world: string): Promise<unknown>;
}

/** The driver's classes that were seen to. */
const seen = new WeakSet<object>();

/** The driver's own side of a page's main frame. */
function mainFrameOf(page: Page): DriverFrame {
  return (
    page as unknown as {
      _connection: { toImpl(of: object): { mainFrame(): DriverFrame } };
    }
  )._connection
    .toImpl(page)
    .mainFrame();
}

/**
 * Has the driver hold a page focused and shown whatever is in front of it,
 * or let go of it, over the driver's own session of the tab: Chrome keeps
 * this for each session apart, and the driver holds every page as it
 * attaches (`CRPage`). It reads what {@link endCrashedFrames} checks the
 * driver for.
 */
export function holdFocus(page: Page, enabled: boolean): Promise<unknown> {
  try {
    const frame = mainFrameOf(page);
    return frame._page.delegate
      ._sessionForFrame(frame)
      ._client.send('Emulation.setFocusEmulationEnabled', { enabled });
  } catch (error) {
    return Promise.reject(error instanceof Error ? error : new Error(String(error)));
  }
}

/** The session of a frame whose renderer crashed, as the driver knows it; `null` for any other. */
function crashedSession(frame: DriverFrame): DriverSession | null {
  let session: DriverSession;
  try {
    session = frame._page.delegate._sessionForFrame(frame)._client;
  } catch {
    // Detached: the driver's method says so itself.
    return null;
  }
  return session._crashed ? session : null;
}

/**
 * Has the driver give up a frame whose renderer crashed (F146), in two
 * places of patchright-core 1.63.0:
 *
 * - `Frame._context`, which finds the world a frame's scripts run in, calls
 *   itself again for as long as the browser names none. A crashed
 *   renderer's debugger session refuses every command on the spot, so those
 *   calls follow each other without a pause, and nothing else of the process
 *   runs again. For such a frame it now fails as the session's own commands
 *   do, with the driver's own error, which its callers know for one of a
 *   crashed page: the session refuses it before anything is sent.
 * - `CRSession._onMessage`: an answer that Chrome sends late, for a command
 *   that the crash already failed, is let go.
 *
 * Nothing changes for any other frame or message: the driver's own method
 * runs as it was called, and what Chrome is sent is the same. It cannot be
 * seen to from outside: the driver hands on its news of a crash by a timer,
 * which is too late by then.
 *
 * What is read here is private, and the driver is pinned to one version: a
 * bump of it checks whether this is still needed (ADR 0016). The classes are
 * reached through a page, so a browser's first one is handed in as it
 * starts.
 *
 * @throws where the driver has not what this needs.
 */
export function endCrashedFrames(page: Page): void {
  const frame = mainFrameOf(page);
  const frames = Object.getPrototypeOf(frame) as DriverFrame;
  const session = frame._page.delegate._sessionForFrame(frame)._client;
  const sessions = Object.getPrototypeOf(session) as DriverSession;
  if (seen.has(frames) && seen.has(sessions)) {
    return;
  }
  // eslint-disable-next-line @typescript-eslint/unbound-method -- called on its own object below
  const own: unknown = frames._context;
  // eslint-disable-next-line @typescript-eslint/unbound-method -- called on its own object below
  const answered: unknown = sessions._onMessage;
  if (
    typeof own !== 'function' ||
    typeof answered !== 'function' ||
    typeof session.send !== 'function' ||
    typeof session._crashed !== 'boolean' ||
    !(session._callbacks instanceof Map)
  ) {
    throw new Error('the driver is not the one Kage knows: a crashed page could stop the sidecar');
  }
  frames._context = function (world) {
    const crashed = crashedSession(this);
    return crashed === null
      ? (own as DriverFrame['_context']).call(this, world)
      : crashed.send('Runtime.evaluate', {});
  };
  sessions._onMessage = function (message) {
    if (this._crashed && message.id !== undefined && !this._callbacks.has(message.id)) {
      return;
    }
    (answered as DriverSession['_onMessage']).call(this, message);
  };
  seen.add(frames);
  seen.add(sessions);
}

/**
 * The commands of a tab's session that Chrome's browser process answers
 * itself, so that they are answered after the tab's renderer crashed too.
 */
const ANSWERED_BY_THE_BROWSER: ReadonlySet<string> = new Set(['Network.setCookie']);

/**
 * Has a session fail what it waits for, and what it is asked after, once
 * `ends` says why for a command: Chrome answers none of those any more. The
 * session sends what it did before.
 */
function endSends(session: CDPSession): (why: (method: string) => Error | null) => void {
  let ended: (method: string) => Error | null = () => null;
  const waiting = new Map<(error: Error) => void, string>();
  const own = session.send.bind(session) as (method: string, params?: object) => Promise<unknown>;
  const send = (method: string, params?: object): Promise<unknown> => {
    const error = ended(method);
    if (error !== null) {
      return Promise.reject(error);
    }
    return new Promise((resolve, reject) => {
      waiting.set(reject, method);
      own(method, params)
        .then(resolve, reject)
        .finally(() => waiting.delete(reject));
    });
  };
  (session as unknown as { send: typeof send }).send = send;
  return (why) => {
    const before = ended;
    ended = (method) => before(method) ?? why(method);
    for (const [fail, method] of waiting) {
      const error = why(method);
      if (error !== null) {
        waiting.delete(fail);
        fail(error);
      }
    }
  };
}

/**
 * Ends what the engine's own debugger session of a tab waits for once the
 * tab's renderer crashed or the tab closed (F146): Chrome answers none of
 * its commands that were under way, nor any after, but those its browser
 * process answers itself while the tab is there. They fail now, as the
 * driver's own do. Only the crash and the close are listened for: Chrome
 * reports a crash to the session by itself, and the driver both to the
 * page. A crash that came before the session did is the driver's to know:
 * Chrome tells a session that attaches later nothing of it.
 *
 * It reads what {@link endCrashedFrames} checks the driver for.
 */
export function endWithCrash(session: CDPSession, page: Page): void {
  const end = endSends(session);
  const crash = new Error('Target crashed');
  const crashed = () => {
    end((method) => (ANSWERED_BY_THE_BROWSER.has(method) ? null : crash));
  };
  const closed = () => {
    end(() => new Error('Target closed'));
  };
  if (page.isClosed()) {
    closed();
  } else if (crashedSession(mainFrameOf(page)) !== null) {
    crashed();
  }
  session.on('Inspector.targetCrashed', crashed);
  page.on('crash', crashed);
  page.on('close', closed);
}

/**
 * Ends what the engine's session of the browser waits for once the browser
 * ended (F146): nothing answers it any more.
 */
export function endWithBrowser(session: CDPSession, context: BrowserContext): void {
  const end = endSends(session);
  context.on('close', () => {
    end(() => new Error('Browser closed'));
  });
}

/**
 * What `work` comes to, or a failure as the browser of `context` ends
 * (F146): the driver waits for good for a tab it opens in a browser that
 * ended meanwhile.
 */
export function orBrowserEnd<T>(context: BrowserContext, work: Promise<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const ended = () => {
      reject(new Error('Browser closed'));
    };
    if (context.browser()?.isConnected() === false) {
      ended();
    }
    context.once('close', ended);
    work.then(resolve, reject).finally(() => context.off('close', ended));
  });
}
