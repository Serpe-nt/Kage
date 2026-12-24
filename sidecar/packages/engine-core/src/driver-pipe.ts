import type { Readable } from 'node:stream';

import type { EngineLog } from './engine.js';

/** How many bytes one message of a browser has at most. */
export interface MessageLimits {
  /** An event: what the browser tells by itself, and nobody asked for. */
  readonly event: number;
  /** The answer to a command, and any message that is not surely an event. */
  readonly answer: number;
}

/**
 * The limits of a browser's messages. An answer may be much longer, as much
 * is read whole: a picture of a page as PNG has 168 million bytes in base64
 * at 2560 by 16,384 pixels where nothing of it can be compressed, the
 * storage of a page at most 126 million, a response's text about 120
 * million, a part of a document 48 million.
 */
export const MESSAGE_LIMITS: MessageLimits = {
  event: 64 * 1024 * 1024,
  answer: 192 * 1024 * 1024,
};

/** How an event begins, with either browser; an answer begins with its `id`. */
const EVENT = Buffer.from('{"method":');

/** What a page sent along with a request, as either browser's driver is told of it. */
interface SentBody {
  postData?: unknown;
  postDataEntries?: unknown;
}

/** A message of the browser's, as far as it is read here. */
export interface DriverMessage {
  readonly method?: string;
  readonly params?: SentBody & { readonly request?: SentBody } & Readonly<Record<string, unknown>>;
}

/** Where the driver reads a browser's messages, as far as it is touched here. */
interface DriverTransport {
  readonly _pipeRead?: Readable;
  _pendingBuffers?: unknown[];
  onmessage?: ((message: DriverMessage) => void) | undefined;
}

/** The driver's own side of a browser's context, as far as it is read here. */
interface DriverSide {
  readonly _browser?: {
    readonly _connection?: { readonly _transport?: DriverTransport };
    readonly options?: { readonly browserProcess?: { kill?(): Promise<unknown> } };
  };
}

/** The events that name a request: Chrome's two, the first of them Firefox's too. */
const REQUEST_EVENTS: ReadonlySet<string> = new Set([
  'Network.requestWillBeSent',
  'Fetch.requestPaused',
]);

/**
 * Counts the bytes of each message a browser writes to `pipe`, which end
 * with a zero byte each, before whoever listened already gets them.
 *
 * @param over called once, with the bytes counted so far, as soon as a
 *   message has more than its limit; nothing is counted after it.
 */
export function countMessages(
  pipe: Readable,
  limits: MessageLimits,
  over: (bytes: number) => void,
): void {
  let bytes = 0;
  // Whether the message is an event, as far as it was seen.
  let event = true;
  const count = (chunk: Buffer): void => {
    let from = 0;
    for (;;) {
      const end = chunk.indexOf(0, from);
      const stop = end === -1 ? chunk.length : end;
      for (let at = from; event && bytes < EVENT.length && at < stop; at += 1, bytes += 1) {
        event = chunk[at] === EVENT[bytes];
        from = at + 1;
      }
      bytes += stop - from;
      if (bytes > (event && bytes >= EVENT.length ? limits.event : limits.answer)) {
        pipe.off('data', count);
        over(bytes);
        return;
      }
      if (end === -1) {
        return;
      }
      bytes = 0;
      event = true;
      from = end + 1;
    }
  };
  pipe.prependListener('data', count);
}

/** Takes what a page sent along with a request out of the event that names it. */
function letGoOfSentBody({ method, params }: DriverMessage): void {
  if (method === undefined || !REQUEST_EVENTS.has(method)) {
    return;
  }
  for (const named of [params, params?.request]) {
    if (named?.postData !== undefined) {
      named.postData = undefined;
    }
    if (named?.postDataEntries !== undefined) {
      named.postDataEntries = undefined;
    }
  }
}

/**
 * Bounds what the driver takes from one browser and keeps of it:
 *
 * - A message longer than its limit ends that browser, as if it had ended of
 *   itself: its running operation fails, its context is worn, and the next
 *   one starts it again on the same profile. No other browser is touched.
 * - The driver is told of a request without the body a page sent with it.
 *   Nothing here reads that, and the driver would keep it, on both of its
 *   sides, for as long as it knows the request. The browser is sent the
 *   same as before.
 *
 * Neither is anything a page can see, but for the browser's end.
 *
 * The names it reads are private, and the drivers are pinned to one version
 * each (patchright-core 1.63.0, playwright-core 1.62.1): a bump checks that
 * they are there still (ADR 0016).
 *
 * @param context the browser's context, right after its launch: before it
 *   shows any page.
 * @param heard told of every message before the driver is.
 * @returns waits for the process of a browser that was ended here, which
 *   holds its profile until it is gone; for any other, not at all.
 * @throws where the driver has not what this needs, so that no browser runs
 *   without it.
 */
export function boundMessages(
  context: object,
  personaId: string,
  log: EngineLog,
  limits = MESSAGE_LIMITS,
  heard: (message: DriverMessage) => void = () => undefined,
): () => Promise<unknown> {
  const { _connection: connection } = context as {
    _connection?: { toImpl?(of: object): DriverSide | undefined };
  };
  let side: DriverSide | undefined;
  try {
    side = connection?.toImpl?.(context);
  } catch (error) {
    // The driver knows the context no more.
    throw new Error('the browser ended as it started', { cause: error });
  }
  const browser = side?._browser;
  const transport = browser?._connection?._transport;
  const pipe = transport?._pipeRead;
  const handOn = transport?.onmessage;
  const ending = browser?.options?.browserProcess;
  if (pipe?.destroyed === true) {
    throw new Error('the browser ended as it started');
  }
  if (
    transport === undefined ||
    typeof pipe?.prependListener !== 'function' ||
    typeof pipe.destroy !== 'function' ||
    typeof handOn !== 'function' ||
    typeof ending?.kill !== 'function' ||
    !Array.isArray(transport._pendingBuffers)
  ) {
    throw new Error('the driver is not the one Kage knows: its messages could not be bounded');
  }
  transport.onmessage = (message) => {
    letGoOfSentBody(message);
    heard(message);
    handOn(message);
  };
  let gone: Promise<unknown> = Promise.resolve();
  countMessages(pipe, limits, (bytes) => {
    log.warn(
      { persona_id: personaId, bytes },
      'a message of the browser is longer than the sidecar reads: the browser is ended',
    );
    // The driver takes the end of the pipe for the browser's; what it holds
    // of the message goes with it.
    pipe.once('close', () => {
      transport._pendingBuffers = [];
    });
    pipe.destroy();
    gone = ending.kill?.().catch(() => undefined) ?? gone;
  });
  return () => gone;
}
