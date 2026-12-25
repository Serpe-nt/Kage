import { EventEmitter } from 'node:events';

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { holdOpenedWindows } from './driver-opened.js';

const LETS_GO = 'Runtime.runIfWaitingForDebugger';
const PREPARES = ['Page.enable', 'Page.getFrameTree', 'Target.setAutoAttach'];

let sessions = 0;

/** A driver with classes of its own, which prepares a tab and lets it go in one breath, as patchright's does. */
function driver() {
  const sent: string[] = [];
  const waiting = new Map<
    string,
    { resolve: (answer: unknown) => void; reject: (error: Error) => void }
  >();
  class Session extends EventEmitter {
    readonly _sessionId: string;
    constructor(readonly _parentSession: Session | null) {
      super();
      sessions += 1;
      this._sessionId = _parentSession === null ? '' : `s${String(sessions)}`;
    }
    send(method: string): Promise<unknown> {
      sent.push(method);
      return new Promise((resolve, reject) => waiting.set(method, { resolve, reject }));
    }
  }
  const pageOf = (session: Session) =>
    ({
      _connection: { toImpl: () => ({ delegate: { _mainFrameSession: { _client: session } } }) },
    }) as never;
  const browser = new Session(null);
  /** What the driver's last command to the tab last opened came to. */
  const over: { letGo: Promise<unknown> } = { letGo: Promise.resolve() };
  browser.on('Target.attachedToTarget', ({ sessionId }: { sessionId: string }) => {
    const session = Object.assign(new Session(browser), { _sessionId: sessionId });
    for (const method of PREPARES) {
      session.send(method).catch(() => undefined);
    }
    over.letGo = session.send(LETS_GO);
  });
  const opens = (canAccessOpener: boolean, waitingForDebugger = true) => {
    sessions += 1;
    browser.emit('Target.attachedToTarget', {
      sessionId: `t${String(sessions)}`,
      waitingForDebugger,
      targetInfo: { canAccessOpener },
    });
  };
  return {
    Session,
    browser,
    first: pageOf(new Session(browser)),
    pageOf,
    sent,
    waiting,
    over,
    opens,
  };
}

describe('a window a page opened (F507)', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('is let go once its page answered, with everything else sent as the driver sends it', async () => {
    const { first, sent, waiting, over, opens } = driver();
    holdOpenedWindows(first);
    opens(true);
    expect(sent).toEqual(PREPARES);
    // Another command's answer says nothing of the page.
    waiting.get('Page.enable')?.resolve({});
    await vi.advanceTimersByTimeAsync(500);
    expect(sent).toEqual(PREPARES);
    waiting.get('Page.getFrameTree')?.resolve({});
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([...PREPARES, LETS_GO]);
    // The driver is told what came of its command, and no clock runs on.
    waiting.get(LETS_GO)?.resolve('gone');
    await expect(over.letGo).resolves.toBe('gone');
    expect(vi.getTimerCount()).toBe(0);
  });

  it('is let go where its page fails to answer, at once, and where it gives none, after a second', async () => {
    const { first, sent, waiting, over, opens } = driver();
    holdOpenedWindows(first);
    opens(true);
    waiting.get('Page.getFrameTree')?.reject(new Error('Target closed'));
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([...PREPARES, LETS_GO]);
    // As before, the driver hears that its own command failed.
    const failed = expect(over.letGo).rejects.toThrow('Target closed');
    waiting.get(LETS_GO)?.reject(new Error('Target closed'));
    await failed;
    sent.length = 0;
    opens(true);
    await vi.advanceTimersByTimeAsync(999);
    expect(sent).toEqual(PREPARES);
    await vi.advanceTimersByTimeAsync(1);
    expect(sent).toEqual([...PREPARES, LETS_GO]);
  });

  it('is the only tab that waits: one with no opener, or that Chrome does not hold, goes at once', () => {
    const { first, sent, opens } = driver();
    holdOpenedWindows(first);
    opens(false);
    opens(true, false);
    expect(sent).toEqual([...PREPARES, LETS_GO, ...PREPARES, LETS_GO]);
  });

  it('is seen to in every browser, by one wrap of the driver’s class', () => {
    const { Session, first, pageOf, sent, opens } = driver();
    holdOpenedWindows(first);
    const wrapped = () => Reflect.get(Session.prototype, 'send') as unknown;
    const send = wrapped();
    holdOpenedWindows(first);
    const other = new Session(null);
    holdOpenedWindows(pageOf(new Session(other)));
    expect(wrapped()).toBe(send);
    expect(other.listenerCount('Target.attachedToTarget')).toBe(1);
    opens(true);
    expect(sent).toEqual(PREPARES);
  });

  it('is refused where the driver has not what it needs', () => {
    const { Session, browser, pageOf } = driver();
    const without = (change: object) => pageOf(Object.assign(new Session(browser), change));
    for (const page of [
      pageOf(undefined as never),
      without({ send: undefined }),
      without({ _sessionId: undefined }),
      without({ _parentSession: null }),
      without({ _parentSession: {} }),
    ]) {
      expect(() => {
        holdOpenedWindows(page);
      }).toThrow('the driver is not the one Kage knows');
    }
  });
});
