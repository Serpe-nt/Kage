import type { Page } from 'patchright';

/** What Chrome says of a tab it has the driver attached to, as far as it is read here. */
interface Attached {
  readonly sessionId: string;
  readonly waitingForDebugger: boolean;
  readonly targetInfo: { readonly canAccessOpener?: boolean };
}

/** A debugger session of the driver's own, as far as it is read here. */
interface DriverSession {
  readonly _sessionId: string;
  readonly _parentSession: DriverSession | null;
  send(method: string, params?: object): Promise<unknown>;
  prependListener(event: 'Target.attachedToTarget', heard: (tab: Attached) => void): unknown;
}

/** The command with which the driver lets a tab go that Chrome holds for it. */
const LETS_GO = 'Runtime.runIfWaitingForDebugger';

/** A command the driver sends every tab before that one, and which the tab's page answers itself. */
const ANSWERED_BY_THE_PAGE = 'Page.getFrameTree';

/** How long a window is held at most, for a page that gives no answer. */
const LONGEST_HOLD_MS = 1000;

/**
 * The windows that are held, by their session, each with the page's answer
 * once it was asked.
 */
const held = new Map<string, Promise<unknown>>();

/** The driver's classes and browsers that were seen to. */
const seen = new WeakSet<object>();

/**
 * Lets a window that a page opened go only once its page answered (F507).
 *
 * Chrome holds a tab for the driver until its preparation is in place, and
 * the page that opened it waits inside `window.open` meanwhile. Chrome
 * tells the new page the place of its window twice: first before there is
 * a window, 0 by 0, and the right one as soon as the page took note of
 * that. The driver sends its preparation and lets the tab go in one breath,
 * so `window.open` came back between the two, and the opener read an outer
 * size of 0 by 0. With no driver it comes back before either and reads what
 * Chrome answered it.
 *
 * The page's answer to a command of the driver's shows that it took note of
 * the first; the second is on its way before the driver has that answer.
 * Chrome is sent the same commands in the same order, the last one later:
 * nothing of the preparation is given up, and the hold is never shorter.
 * It concerns only a window whose opener can look at it. Any other
 * (`noopener`, a tab the engine opens) has no page that waits, and one that
 * may answer nothing until it is let go.
 *
 * What is read here is private, and the driver is pinned to one version: a
 * bump of it checks whether this is still needed (ADR 0016). A browser's
 * first page is handed in as it starts, before any page can open a window.
 *
 * @throws where the driver has not what this needs.
 */
export function holdOpenedWindows(page: Page): void {
  const side = (
    page as unknown as {
      _connection: {
        toImpl(of: object): {
          delegate?: { _mainFrameSession?: { _client?: Partial<DriverSession> } };
        };
      };
    }
  )._connection.toImpl(page);
  const session = side.delegate?._mainFrameSession?._client;
  const browser = session?._parentSession;
  if (
    session === undefined ||
    typeof session.send !== 'function' ||
    typeof session._sessionId !== 'string' ||
    typeof browser?.prependListener !== 'function'
  ) {
    throw new Error('the driver is not the one Kage knows: a window a page opens has no size');
  }
  if (!seen.has(browser)) {
    // Before the driver hears of the tab itself: it sends everything as it does.
    browser.prependListener('Target.attachedToTarget', (tab) => {
      if (tab.waitingForDebugger && tab.targetInfo.canAccessOpener === true) {
        held.set(tab.sessionId, Promise.resolve());
      }
    });
    seen.add(browser);
  }
  const sessions = Object.getPrototypeOf(session) as DriverSession;
  if (seen.has(sessions)) {
    return;
  }
  // eslint-disable-next-line @typescript-eslint/unbound-method -- called on its own object below
  const own = sessions.send;
  sessions.send = function (method, params) {
    const send = () => own.call(this, method, params);
    const answered = held.get(this._sessionId);
    if (answered === undefined) {
      return send();
    }
    if (method === ANSWERED_BY_THE_PAGE) {
      const answer = send();
      held.set(
        this._sessionId,
        answer.catch(() => undefined),
      );
      return answer;
    }
    if (method !== LETS_GO) {
      return send();
    }
    held.delete(this._sessionId);
    return atMost(answered, LONGEST_HOLD_MS).then(send);
  };
  seen.add(sessions);
}

/** Waits for something that never fails, but no longer than so many milliseconds. */
function atMost(what: Promise<unknown>, ms: number): Promise<void> {
  return new Promise((resolve) => {
    const longest = setTimeout(resolve, ms);
    void what.then(() => {
      clearTimeout(longest);
      resolve();
    });
  });
}
