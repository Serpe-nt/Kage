import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { RunningRequests } from './running-requests.js';
import type { DriverPage, DriverRequest, DriverResponse } from './session.js';

/** A tab whose events a test tells. */
function tab(unreadUntold = false) {
  const listeners = new Map<string, ((value: unknown) => void)[]>();
  const on = (event: string, listener: (value: unknown) => void) => {
    listeners.set(event, [...(listeners.get(event) ?? []), listener]);
  };
  const emit = (event: string, value?: unknown) => {
    for (const listener of listeners.get(event) ?? []) {
      listener(value);
    }
  };
  const onRestored = (listener: () => void) => {
    on('restored', listener);
  };
  const page = { on, onRestored } as unknown as DriverPage;
  return { running: new RunningRequests(page, unreadUntold), emit };
}

const main = { isDetached: () => false, url: () => 'https://www.example.org/next#there' };

const request = (kind = 'fetch', frame: () => unknown = () => main): DriverRequest =>
  ({
    resourceType: () => kind,
    isNavigationRequest: () => kind === 'document',
    frame,
  }) as unknown as DriverRequest;

const answer = (
  asked: DriverRequest,
  headers: Record<string, string> = {},
  status = 200,
  url = 'https://www.example.org/next',
): DriverResponse =>
  ({
    request: () => asked,
    url: () => url,
    status: () => status,
    headers: () => headers,
  }) as unknown as DriverResponse;

describe('the requests of a tab that run', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  /** How long a wait takes from now on; what goes wrong is its answer. */
  const waits = async (
    running: RunningRequests,
    timeout = 60_000,
    over?: () => boolean,
  ): Promise<number | Error> => {
    const began = Date.now();
    const wait: { ended: number | Error | null } = { ended: null };
    running.idle(timeout, over).then(
      () => {
        wait.ended = Date.now() - began;
      },
      (thrown: unknown) => {
        wait.ended = thrown as Error;
      },
    );
    while (wait.ended === null) {
      await vi.advanceTimersByTimeAsync(10);
    }
    return wait.ended;
  };

  it('counts the half second from the wait on, however long nothing ran before it (F542)', async () => {
    const { running } = tab();
    await vi.advanceTimersByTimeAsync(10_000);
    const took = await waits(running);
    expect(took).toBeGreaterThanOrEqual(500);
    expect(took).toBeLessThan(600);
  });

  it('waits for a request that began before it, to the end of its answer (F542)', async () => {
    const { running, emit } = tab();
    const asked = request();
    emit('request', asked);
    setTimeout(() => {
      emit('response', answer(asked));
    }, 20_000);
    setTimeout(() => {
      emit('requestfinished', asked);
    }, 22_000);
    const took = await waits(running);
    expect(took).toBeGreaterThanOrEqual(22_500);
    expect(took).toBeLessThan(22_600);
  });

  it('begins the half second anew with a request too short for a look to see', async () => {
    const { running, emit } = tab();
    setTimeout(() => {
      const asked = request('image');
      emit('request', asked);
      emit('requestfailed', asked);
    }, 401);
    const took = await waits(running);
    expect(took).toBeGreaterThanOrEqual(901);
    expect(took).toBeLessThan(1000);
  });

  /** A `fetch` whose answer has begun, and whose end is not told. */
  const begun = (
    emit: (event: string, value?: unknown) => void,
    headers: Record<string, string>,
    kind = 'fetch',
  ) => {
    const asked = request(kind);
    emit('request', asked);
    emit('response', answer(asked, headers));
  };

  it('gives an answer Chrome tells no end of, unless the page reads it, five seconds (F543)', async () => {
    const { running, emit } = tab(true);
    begun(emit, { 'cache-control': 'private, no-store', 'content-length': '5000' });
    const took = await waits(running);
    expect(took).toBeGreaterThanOrEqual(5000);
    expect(took).toBeLessThan(5700);
    // Long over: nothing is waited for again.
    expect(await waits(running)).toBeLessThan(600);
  });

  it('takes such an answer for ended with its head where that says how short it is (F543)', async () => {
    const { running, emit } = tab(true);
    begun(emit, { 'cache-control': 'no-store', 'content-length': '2' });
    expect(await waits(running)).toBeLessThan(600);
  });

  it.each<[string, boolean, Record<string, string>, string]>([
    ['Chrome reads by itself', true, { 'content-length': '2' }, 'fetch'],
    ['an `XMLHttpRequest` reads', true, { 'cache-control': 'no-store' }, 'xhr'],
    ['Firefox tells the end of', false, { 'cache-control': 'no-store' }, 'fetch'],
  ])(
    'waits for the end of an answer that %s, however late',
    async (_what, untold, headers, kind) => {
      const { running, emit } = tab(untold);
      begun(emit, headers, kind);
      expect(await waits(running, 30_000)).toMatchObject({ name: 'TimeoutError' });
    },
  );

  it.each(['eventsource', 'media', 'ping', 'beacon'])('does not count %s', async (kind) => {
    const { running, emit } = tab();
    const asked = request(kind);
    emit('request', asked);
    emit('response', answer(asked));
    expect(await waits(running)).toBeLessThan(600);
  });

  it('lets go of what a document asked for once another takes its frame', async () => {
    const { running, emit } = tab();
    const document = request('document');
    emit('request', request());
    emit('request', document);
    emit('response', answer(document, {}, 302));
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    emit('response', answer(document));
    emit('requestfinished', document);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    // What the new document asked for itself is its own.
    const own = request();
    emit('request', own);
    emit('framenavigated', main);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    emit('requestfinished', own);
    expect(await waits(running)).toBeLessThan(600);
  });

  it('keeps what a page asked for whose tab was answered with a file, whatever its address says later', async () => {
    const { running, emit } = tab();
    const [asked, file] = [request(), request('document')];
    emit('request', asked);
    emit('request', file);
    emit('response', answer(file, {}, 200, 'https://www.example.org/file.zip'));
    emit('requestfailed', file);
    emit('framenavigated', main);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    emit('requestfinished', asked);
    expect(await waits(running)).toBeLessThan(600);
  });

  it('lets go of what it is told belongs to a page that was left', async () => {
    const { running, emit } = tab();
    emit('request', request());
    const left = running.now();
    const own = request();
    emit('request', own);
    running.forget(left);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    emit('requestfinished', own);
    expect(await waits(running)).toBeLessThan(600);
  });

  it('lets go of what a page asked for once the tab shows one it had kept, and of nothing for another address alone (F681)', async () => {
    const { running, emit } = tab();
    const [left, own] = [request(), request()];
    emit('request', left);
    // An address its script gave the page, or a fragment.
    emit('framenavigated', main);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    emit('restored');
    emit('framenavigated', main);
    expect(await waits(running)).toBeLessThan(600);
    // What the page that came back asks for is its own.
    emit('request', own);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
  });

  it('keeps what another frame asked for, until that frame is gone', async () => {
    const { running, emit } = tab();
    let detached = false;
    const frame = { isDetached: () => detached };
    const document = request('document');
    emit(
      'request',
      request('fetch', () => frame),
    );
    emit('request', document);
    emit('response', answer(document));
    emit('requestfinished', document);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    detached = true;
    expect(await waits(running)).toBeLessThan(600);
  });

  it('counts a request whose frame the driver does not know', async () => {
    const { running, emit } = tab();
    const asked = request('fetch', () => {
      throw new Error('Service Worker requests do not have an associated frame.');
    });
    emit('request', asked);
    expect(await waits(running, 1000)).toBeInstanceOf(Error);
    emit('requestfinished', asked);
    expect(await waits(running)).toBeLessThan(600);
  });

  it('names its timeout as the drivers name theirs, and ends with the tab or the work', async () => {
    const { running, emit } = tab();
    emit('request', request());
    expect(await waits(running, 2000)).toMatchObject({
      name: 'TimeoutError',
      message: 'Timeout 2000ms exceeded: the network was not idle',
    });
    let looks = 0;
    const over = () => {
      looks += 1;
      return looks > 3;
    };
    expect(await waits(running, 60_000, over)).toMatchObject({ name: 'Error' });
    emit('close');
    expect(await waits(running)).toMatchObject({ name: 'Error' });
  });
});
