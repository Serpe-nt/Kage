import type { DriverFrame, DriverPage, DriverRequest, DriverResponse } from './session.js';

/** How long no request may run until the network counts as idle. */
export const IDLE_MS = 500;

/**
 * How long an answer still counts from its beginning, where its end may never
 * be told ({@link mayStayUnread}).
 */
export const UNREAD_LIMIT_MS = 5000;

/** An answer that says it is no longer than this is there with its head. */
const SHORT_ANSWER = 4096;

/**
 * What a page has open without waiting for its end: event streams, video and
 * sound, and beacons. A WebSocket is none of them: no driver tells of it as a
 * request.
 */
const UNCOUNTED: ReadonlySet<string> = new Set(['eventsource', 'media', 'ping', 'beacon']);

/** How often the count is looked at. */
const LOOK_MS = 40;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** The frame of a request; `null` where the driver knows none (any more). */
function frameOf(request: DriverRequest): unknown {
  try {
    return request.frame();
  } catch {
    return null;
  }
}

/** Whether a frame left its page: nobody tells the end of what it had asked for. */
function isGone(frame: unknown): boolean {
  const { isDetached } = (frame ?? {}) as { isDetached?: () => boolean };
  return typeof isDetached === 'function' && isDetached.call(frame);
}

const withoutFragment = (url: string): string => url.split('#', 1)[0] ?? url;

/**
 * Whether a frame shows the document it was answered with at `address`, or
 * the browser's own page for it. A frame answered with a file stays on the
 * page it has, whatever that page's script writes into its address.
 */
function shows(frame: DriverFrame, address: string): boolean {
  const url = frame.url();
  return !/^https?:/i.test(url) || withoutFragment(url) === withoutFragment(address);
}

/** Whether an answer of this status has a document for the frame that asked for one. */
const bringsDocument = (status: number): boolean =>
  status !== 204 && status !== 205 && (status < 300 || status >= 400);

/**
 * Whether Chrome may never tell the end of an answer: one to a script's
 * `fetch` that no cache may keep. Chrome reads such a one only as the script
 * does, and many scripts never do (a small `POST` that reports something);
 * any other it reads to its end by itself (F543).
 */
function mayStayUnread(response: DriverResponse): boolean {
  return (
    response.request().resourceType() === 'fetch' &&
    /\bno-store\b/i.test(response.headers()['cache-control'] ?? '')
  );
}

/** Whether an answer says that it is there with its head. */
function isShort(response: DriverResponse): boolean {
  const length = response.headers()['content-length'];
  return length !== undefined && Number(length) <= SHORT_ANSWER;
}

/**
 * The requests of a tab that run now (F542). The drivers' own `networkidle`
 * is a state a document reaches once: it stands from the first quiet half
 * second on, whatever the page asks for after it, and it never comes where
 * the end of one request is not told.
 *
 * A request runs from when it was asked until it failed or its answer came
 * to its end. It only listens: a page notices nothing of it.
 */
export class RunningRequests {
  /** Until when each counts at most; `null` for one whose end will be told. */
  private readonly running = new Map<DriverRequest, number | null>();
  /**
   * By frame, the address a navigation of it was answered at and what the
   * frame's page still waited for then: it goes with that page.
   */
  private readonly leaving = new Map<unknown, { address: string; asked: DriverRequest[] }>();
  /** When a request last began, was answered or ended. */
  private moved = 0;
  private gone = false;

  /**
   * @param page a tab that is open, listened to from here on.
   * @param unreadUntold whether the browser tells no end of an answer that
   *   the page does not read, as Chrome does.
   */
  constructor(
    page: DriverPage,
    private readonly unreadUntold = false,
  ) {
    page.on('request', (asked) => {
      if (!UNCOUNTED.has(asked.resourceType())) {
        this.moved = Date.now();
        this.running.set(asked, null);
      }
    });
    page.on('response', (response) => {
      this.answered(response);
    });
    const over = (ended: DriverRequest): void => {
      if (this.running.delete(ended)) {
        this.moved = Date.now();
      }
    };
    page.on('framenavigated', (frame) => {
      const left = this.leaving.get(frame);
      if (left !== undefined && shows(frame, left.address)) {
        this.leaving.delete(frame);
        this.forget(left.asked);
      }
    });
    page.onRestored?.(() => {
      // It came with no answer that says so, and has asked for nothing yet:
      // what runs is of the page that was left (F681). What no frame asked for
      // is no page's.
      this.forget(this.now().filter((asked) => frameOf(asked) !== null));
    });
    page.on('requestfinished', over);
    page.on('requestfailed', over);
    const gone = (): void => {
      this.gone = true;
    };
    page.on('crash', gone);
    page.on('close', gone);
  }

  /** The requests that run now: what a page that is about to be left still waits for. */
  now(): readonly DriverRequest[] {
    return [...this.running.keys()];
  }

  /**
   * Lets go of requests of a page the tab no longer shows. Not every end of
   * them is told: Chrome may keep the page as it is, for a way back to it.
   */
  forget(asked: readonly DriverRequest[]): void {
    for (const request of asked) {
      this.running.delete(request);
    }
  }

  /**
   * Waits until no request ran for {@link IDLE_MS}, counted from this call
   * on: what was quiet before it says nothing of what runs now.
   *
   * @param over asked at every look: `true` ends the wait, for work that is over.
   * @throws an error named as the drivers name their timeouts once the time
   *   is up, and another where the tab is gone or the work is over.
   */
  async idle(timeoutMs: number, over: () => boolean = () => false): Promise<void> {
    const began = Date.now();
    let quietSince = began;
    for (;;) {
      if (this.gone || over()) {
        throw new Error('the page is gone, or the wait for its network is over');
      }
      const now = Date.now();
      if (this.runs(now)) {
        quietSince = now;
      } else if (now - Math.max(quietSince, this.moved) >= IDLE_MS) {
        return;
      }
      if (now - began >= timeoutMs) {
        const late = new Error(`Timeout ${timeoutMs}ms exceeded: the network was not idle`);
        late.name = 'TimeoutError';
        throw late;
      }
      await sleep(LOOK_MS);
    }
  }

  /** Whether any request runs; forgets those whose end will not be told. */
  private runs(now: number): boolean {
    for (const [request, until] of this.running) {
      if ((until !== null && now >= until) || isGone(frameOf(request))) {
        this.running.delete(request);
      }
    }
    return this.running.size > 0;
  }

  private answered(response: DriverResponse): void {
    const request = response.request();
    if (!this.running.has(request)) {
      return;
    }
    this.moved = Date.now();
    if (request.isNavigationRequest() && bringsDocument(response.status())) {
      // Another document takes the frame, unless the answer is a file.
      const frame = frameOf(request);
      this.leaving.set(frame, {
        address: response.url(),
        asked: this.now().filter((other) => other !== request && frameOf(other) === frame),
      });
    }
    if (this.unreadUntold && mayStayUnread(response)) {
      this.running.set(request, this.moved + (isShort(response) ? 0 : UNREAD_LIMIT_MS));
    }
  }
}
