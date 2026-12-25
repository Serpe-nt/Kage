import { EventEmitter } from 'node:events';

import { describe, expect, it } from 'vitest';

import {
  endCrashedFrames,
  endWithBrowser,
  endWithCrash,
  holdFocus,
  orBrowserEnd,
} from './driver-crash.js';

/** How often a frame of the fake driver asks at most, where the driver's would go on for good. */
const ASKS = 1000;

/** The driver's own error for a command of a session whose target is gone. */
class ProtocolError extends Error {}

/** A driver with classes of its own, whose frame and session do as patchright's. */
function driver() {
  const sent: string[] = [];
  class Session {
    _crashed = false;
    readonly _callbacks = new Map<number, (answer: unknown) => void>();
    pending: null | (() => void) = null;
    private id = 0;
    send(method: string): Promise<unknown> {
      if (this._crashed) {
        return Promise.reject(new ProtocolError('crashed'));
      }
      sent.push(method);
      this.id += 1;
      const id = this.id;
      return new Promise((resolve) => this._callbacks.set(id, resolve));
    }
    _onMessage(message: { id?: number; result?: unknown }): void {
      const answer = message.id === undefined ? undefined : this._callbacks.get(message.id);
      if (answer !== undefined && message.id !== undefined) {
        this._callbacks.delete(message.id);
        answer(message.result);
        return;
      }
      if (message.id !== undefined) {
        throw new Error('an answer of no command');
      }
      heard.push(message);
    }
    _markAsCrashed(): void {
      this._crashed = true;
      this._callbacks.clear();
    }
  }
  const heard: object[] = [];
  const client = new Session();
  const asked: { frame: unknown; world: string }[] = [];
  let detached = false;
  class Frame {
    readonly _page = {
      delegate: {
        _sessionForFrame: (): { _client: Session } => {
          if (detached) {
            throw new Error('Frame was detached');
          }
          return { _client: client };
        },
      },
    };
    world: object | undefined;
    async _context(world: string): Promise<unknown> {
      asked.push({ frame: this, world });
      if (asked.length >= ASKS) {
        throw new Error('it asks without end');
      }
      if (detached) {
        throw new Error('Frame was detached');
      }
      if (this.world === undefined && !client._crashed) {
        await new Promise<void>((resolve) => (client.pending = resolve));
      }
      await Promise.resolve();
      return this.world ?? this._context(world);
    }
  }
  const frame = new Frame();
  const page = { _connection: { toImpl: () => ({ mainFrame: () => frame }) } };
  return {
    Frame,
    Session,
    frame,
    page: page as never,
    client,
    asked,
    sent,
    heard,
    detach: () => {
      detached = true;
    },
  };
}

describe('the focus the driver holds', () => {
  it('is let go and held over the driver’s own session of the top frame, and fails as that does', async () => {
    const { page, client, sent, detach } = driver();
    void holdFocus(page, false);
    expect(sent).toEqual(['Emulation.setFocusEmulationEnabled']);
    client._markAsCrashed();
    await expect(holdFocus(page, true)).rejects.toThrow('crashed');
    detach();
    await expect(holdFocus(page, true)).rejects.toThrow('detached');
    await expect(holdFocus({} as never, true)).rejects.toBeInstanceOf(Error);
  });
});

describe('a frame whose renderer crashed (F146)', () => {
  it('is given up at the next look for its world, with the driver’s own error, and nothing sent', async () => {
    const { frame, page, client, asked, sent } = driver();
    endCrashedFrames(page);
    client._markAsCrashed();
    await expect(frame._context('utility')).rejects.toThrow(ProtocolError);
    await expect(frame._context('main')).rejects.toThrow('crashed');
    expect([asked, sent]).toEqual([[], []]);
  });

  it('is given up where it crashes while the driver waits for its world', async () => {
    const { frame, page, client, asked } = driver();
    endCrashedFrames(page);
    const world = frame._context('utility');
    client._markAsCrashed();
    client.pending?.();
    await expect(world).rejects.toThrow(ProtocolError);
    expect(asked).toHaveLength(1);
  });

  it('is the only one that changes: every other call is the driver’s own', async () => {
    const { Frame, frame, page, client, asked } = driver();
    const answer = Promise.resolve('world');
    Frame.prototype._context = function (world) {
      asked.push({ frame: this, world });
      return answer;
    };
    endCrashedFrames(page);
    const other = new Frame();
    // The very promise of the driver's, with no turn of the loop added.
    expect(frame._context('main')).toBe(answer);
    expect(other._context('utility')).toBe(answer);
    expect(asked).toEqual([
      { frame, world: 'main' },
      { frame: other, world: 'utility' },
    ]);
    expect(client._crashed).toBe(false);
    await answer;
  });

  it('is told apart from a detached one, of which the driver speaks itself', async () => {
    const { frame, page, client, detach } = driver();
    endCrashedFrames(page);
    client._markAsCrashed();
    detach();
    await expect(frame._context('utility')).rejects.toThrow('Frame was detached');
  });

  it('is seen to once for every browser of the driver', () => {
    const { Frame, Session, page } = driver();
    endCrashedFrames(page);
    const once = [
      Object.getOwnPropertyDescriptor(Frame.prototype, '_context'),
      Object.getOwnPropertyDescriptor(Session.prototype, '_onMessage'),
    ];
    endCrashedFrames(page);
    expect([
      Object.getOwnPropertyDescriptor(Frame.prototype, '_context'),
      Object.getOwnPropertyDescriptor(Session.prototype, '_onMessage'),
    ]).toEqual(once);
  });

  it.each([
    [
      'the method',
      (known: ReturnType<typeof driver>) =>
        Reflect.deleteProperty(known.Frame.prototype, '_context'),
    ],
    [
      'the mark of a crash',
      (known: ReturnType<typeof driver>) => Reflect.deleteProperty(known.client, '_crashed'),
    ],
    [
      'the commands under way',
      (known: ReturnType<typeof driver>) => Reflect.deleteProperty(known.client, '_callbacks'),
    ],
    [
      'the answers of a session',
      (known: ReturnType<typeof driver>) =>
        Reflect.deleteProperty(known.Session.prototype, '_onMessage'),
    ],
    [
      'the commands of a session',
      (known: ReturnType<typeof driver>) => Reflect.deleteProperty(known.Session.prototype, 'send'),
    ],
    [
      'the session of a frame',
      (known: ReturnType<typeof driver>) =>
        Reflect.deleteProperty(known.frame._page.delegate, '_sessionForFrame'),
    ],
    [
      'its own side of a page',
      (known: ReturnType<typeof driver>) =>
        Reflect.deleteProperty((known.page as { _connection: object })._connection, 'toImpl'),
    ],
  ])('is refused at the start where the driver no longer has %s', (_what, change) => {
    const known = driver();
    change(known);
    expect(() => {
      endCrashedFrames(known.page);
    }).toThrow();
  });
});

describe('an answer that comes after the renderer crashed (F146)', () => {
  it('is let go where the crash failed its command already', () => {
    const { page, client, heard } = driver();
    endCrashedFrames(page);
    void client.send('Network.enable');
    client._markAsCrashed();
    expect(() => {
      client._onMessage({ id: 1, result: {} });
    }).not.toThrow();
    // Its events are still the driver's.
    client._onMessage({});
    expect(heard).toEqual([{}]);
  });

  it('is the driver’s own where the session did not crash: answers, events, and an answer of no command', async () => {
    const { page, client, heard } = driver();
    endCrashedFrames(page);
    const command = client.send('Network.enable');
    client._onMessage({ id: 1, result: 'answered' });
    await expect(command).resolves.toBe('answered');
    client._onMessage({});
    expect(heard).toEqual([{}]);
    expect(() => {
      client._onMessage({ id: 7 });
    }).toThrow('an answer of no command');
  });

  it('is the driver’s own where it is the answer of a command still waited for', async () => {
    const { page, client } = driver();
    endCrashedFrames(page);
    const command = client.send('Network.enable');
    // Crashed, though nobody failed the command yet.
    client._crashed = true;
    client._onMessage({ id: 1, result: 'answered' });
    await expect(command).resolves.toBe('answered');
  });
});

/** A session that answers what `answers` holds and nothing else, as Chrome does once the renderer is gone. */
const fakeSession = () => {
  const sent: string[] = [];
  const answers = new Map<string, unknown>();
  const session = Object.assign(new EventEmitter(), {
    send: (method: string, params?: object) => {
      sent.push(method + JSON.stringify(params ?? {}));
      return answers.has(method)
        ? Promise.resolve(answers.get(method))
        : new Promise<unknown>(() => undefined);
    },
  });
  return { session, sent, answers };
};

describe('the engine’s own session of a tab whose renderer crashed (F146)', () => {
  /** A page as the driver has it, whose renderer crashed already, or that closed, where `before` says so. */
  const pageOf = (before: 'crashed' | 'closed' | null = null) =>
    Object.assign(new EventEmitter(), {
      isClosed: () => before === 'closed',
      _connection: {
        toImpl: () => ({
          mainFrame: () => ({
            _page: {
              delegate: {
                _sessionForFrame: () => ({ _client: { _crashed: before === 'crashed' } }),
              },
            },
          }),
        }),
      },
    });

  const sessionOf = (before: 'crashed' | 'closed' | null = null) => {
    const { session, sent, answers } = fakeSession();
    const page = pageOf(before);
    endWithCrash(session as never, page as never);
    return { session, page, sent, answers };
  };

  it('sends what it did, and has its answers', async () => {
    const { session, sent, answers } = sessionOf();
    answers.set('Log.enable', { done: true });
    await expect(session.send('Log.enable', { x: 1 })).resolves.toEqual({ done: true });
    expect(sent).toEqual(['Log.enable{"x":1}']);
  });

  it.each([
    [
      'Chrome tells the session',
      (known: ReturnType<typeof sessionOf>) => known.session.emit('Inspector.targetCrashed', {}),
    ],
    [
      'the driver tells the page',
      (known: ReturnType<typeof sessionOf>) => known.page.emit('crash'),
    ],
  ])('fails what it waits for, and what comes after, where %s', async (_who, crash) => {
    const known = sessionOf();
    const waiting = known.session.send('Network.enable');
    crash(known);
    await expect(waiting).rejects.toThrow('Target crashed');
    await expect(known.session.send('Page.enable')).rejects.toThrow('Target crashed');
    // The later one is not sent.
    expect(known.sent).toEqual(['Network.enable{}']);
    crash(known);
  });

  it('fails all it is asked where the crash came before it', async () => {
    const { session, sent } = sessionOf('crashed');
    await expect(session.send('Target.getTargetInfo')).rejects.toThrow('Target crashed');
    expect(sent).toEqual([]);
  });

  it('still sends what the browser process answers itself, and has its answer', async () => {
    const { session, page, sent, answers } = sessionOf('crashed');
    answers.set('Network.setCookie', { success: true });
    await expect(session.send('Network.setCookie', { name: 'a' })).resolves.toEqual({
      success: true,
    });
    await expect(session.send('Network.setCookie', { name: 'b' })).resolves.toEqual({
      success: true,
    });
    answers.delete('Network.setCookie');
    const unanswered = session.send('Network.setCookie', { name: 'c' });
    // Until the tab is gone.
    page.emit('close');
    await expect(unanswered).rejects.toThrow('Target closed');
    await expect(session.send('Network.setCookie', {})).rejects.toThrow('Target closed');
    expect(sent).toEqual([
      'Network.setCookie{"name":"a"}',
      'Network.setCookie{"name":"b"}',
      'Network.setCookie{"name":"c"}',
    ]);
  });

  it('fails what it waits for, and all after, where the tab closes, or closed before', async () => {
    const known = sessionOf();
    const waiting = known.session.send('Runtime.evaluate');
    known.page.emit('close');
    await expect(waiting).rejects.toThrow('Target closed');
    await expect(known.session.send('Page.enable')).rejects.toThrow('Target closed');
    const { session, sent } = sessionOf('closed');
    await expect(session.send('Log.enable')).rejects.toThrow('Target closed');
    expect([known.sent, sent]).toEqual([['Runtime.evaluate{}'], []]);
  });

  it('keeps the crash for what it failed where the tab closes after', async () => {
    const known = sessionOf();
    known.page.emit('crash');
    known.page.emit('close');
    await expect(known.session.send('Page.enable')).rejects.toThrow('Target crashed');
  });

  it('passes the failure of a command on', async () => {
    const failing = Object.assign(new EventEmitter(), {
      send: (method: string) =>
        Promise.reject(new Error(`No target with given id found: ${method}`)),
    });
    endWithCrash(failing as never, pageOf() as never);
    await expect(failing.send('Target.getTargetInfo')).rejects.toThrow('No target with given id');
  });
});

describe('the engine’s session of a browser that ended (F146)', () => {
  it('sends what it did until then, and fails what it waits for and all after', async () => {
    const { session, sent, answers } = fakeSession();
    const context = new EventEmitter();
    endWithBrowser(session as never, context as never);
    answers.set('Browser.getVersion', { product: 'Chrome' });
    await expect(session.send('Browser.getVersion')).resolves.toEqual({ product: 'Chrome' });
    const waiting = session.send('Storage.getCookies');
    context.emit('close');
    await expect(waiting).rejects.toThrow('Browser closed');
    await expect(session.send('Browser.getVersion')).rejects.toThrow('Browser closed');
    expect(sent).toEqual(['Browser.getVersion{}', 'Storage.getCookies{}']);
  });
});

describe('what the driver does in a browser that ends meanwhile (F146)', () => {
  const contextOf = (connected = true) =>
    Object.assign(new EventEmitter(), { browser: () => ({ isConnected: () => connected }) });

  it('is what it comes to while the browser is there', async () => {
    const context = contextOf();
    await expect(orBrowserEnd(context as never, Promise.resolve('tab'))).resolves.toBe('tab');
    await expect(
      orBrowserEnd(context as never, Promise.reject(new Error('refused'))),
    ).rejects.toThrow('refused');
    // Nothing is left listening.
    expect(context.listenerCount('close')).toBe(0);
  });

  it('fails as the browser ends, or where it ended before', async () => {
    const context = contextOf();
    const never = new Promise<string>(() => undefined);
    const waiting = orBrowserEnd(context as never, never);
    context.emit('close');
    await expect(waiting).rejects.toThrow('Browser closed');
    await expect(orBrowserEnd(contextOf(false) as never, never)).rejects.toThrow('Browser closed');
  });
});
