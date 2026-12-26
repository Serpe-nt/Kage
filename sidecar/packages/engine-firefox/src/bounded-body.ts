import { createHash } from 'node:crypto';
import { setTimeout as sleep } from 'node:timers/promises';

import { Turns, type DriverMessage, type EngineLog, type ReadBody } from '@kage/engine-core';
import type { Frame, Page, Request, Response } from 'playwright-core';

import { AnswerLog } from './answer-log.js';
import type { BodyGuard, DoubtedSites } from './body-guard.js';
import {
  answerEntry,
  answerKeys,
  cacheKeys,
  codingsOf,
  unpacked,
  type Coding,
} from './cache-entry.js';
import { CutAnswers } from './cut-answers.js';

/** How many bytes of bodies, unpacked, the browser's driver is asked for. */
export interface BodyLimits {
  /** Up to here an answer waits for no turn. */
  readonly small: number;
  /** Up to here an answer is asked for whatever else would give it. */
  readonly whole: number;
  /** Up to here one the browser's cache does not hold is. */
  readonly uncached: number;
  /** All those asked for at one time, over every browser of the sidecar. */
  readonly together: number;
}

/**
 * The limits of the bodies a browser is asked for. Its driver unpacks one
 * whole and takes some thirty times its size while it does (100 MB: 2.7 GB),
 * in a container that has 4 GB for three browsers.
 */
export const BODY_LIMITS: BodyLimits = {
  small: 256_000,
  whole: 8_000_000,
  uncached: 16_000_000,
  together: 16_000_000,
};

/** How long a turn to ask for a body is held at most ({@link Turns}). */
export const TURN_HOLD_MS = 30_000;

/** How much larger than sent an answer of `gzip` or `deflate` can be. */
const DEFLATE_RATIO = 1032;

/** The most bytes of an answer as sent that Firefox's driver keeps; it has no body of a longer one (F334). */
const DRIVER_KEEPS = 10 * 1024 * 1024;

/** How long all of it may take once the answer ended: no request waits longer for a body. */
const READ_MS = 10_000;

/** How long the page is asked for the size of an answer that ended. */
const SIZE_MS = 3_000;

/** How long the entry of an answer that ended is waited for: it is there some 2 to 30 ms after it. */
const ENTRY_MS = 1_000;

/** How long after the first look at a size a second has to find the same. */
const SURE_MS = 100;

/** The most addresses asked with `OPTIONS` that are kept of a browser: no size is known after that. */
const UNTOLD_KEPT = 65_536;

/** The most watched bodies of one browser under way at once: a picture of its page takes the room of all. */
const WATCHED = 64;

/** How long a picture waits for the watched bodies under way. */
const PICTURE_WAIT_MS = 3_000;

/** How much longer a size is waited for where the entry of the answer is there already. */
const SIZE_LEFT_MS = 500;

/** The most answers of one address that are told apart: its sizes are unknown after that. */
const SAME_KEPT = 256;

/** The most answers to scripts whose sizes are kept of one document, and the most addresses counted. */
const ANSWERS_KEPT = 4096;

/**
 * Has the browser tell the sizes of every answer a script of the document
 * gets from here on, and of those it still lists. It runs in a world of the
 * browser's that the page cannot look into, and an observer there changes
 * nothing of the page's own list, which holds 250 and which a page may clear.
 */
const LISTEN = `(() => {
  if (globalThis.kageAnswers !== undefined) return;
  const by = new Map();
  let kept = 0;
  const keep = (entries) => {
    for (const { name, initiatorType, encodedBodySize, decodedBodySize } of entries) {
      if ((initiatorType !== 'fetch' && initiatorType !== 'xmlhttprequest') || kept >= ${ANSWERS_KEPT}) continue;
      kept += 1;
      const address = name.split('#')[0];
      if (!by.has(address)) by.set(address, []);
      by.get(address).push([encodedBodySize, decodedBodySize]);
    }
  };
  const observer = new PerformanceObserver((list) => keep(list.getEntries()));
  observer.observe({ type: 'resource', buffered: true });
  globalThis.kageAnswers = (address, packed) => {
    keep(observer.takeRecords());
    if (kept >= ${ANSWERS_KEPT}) return null;
    const told = by.get(address) ?? [];
    return [
      told.filter(([sent]) => sent === packed).map(([, size]) => size),
      told.length,
      told.filter(([sent]) => sent === 0).length,
      globalThis.origin,
    ];
  };
})()`;

/** The sizes of the document itself, whose entry no page can clear. */
const DOCUMENT_SIZES = `(() => {
  const [entry] = performance.getEntriesByType('navigation');
  return entry === undefined || entry.responseEnd === 0 ? null : [entry.name, entry.encodedBodySize, entry.decodedBodySize];
})()`;

const withoutFragment = (url: string) => url.split('#')[0] ?? '';

/**
 * The size of an answer unpacked, by what the browser says of the answers it
 * may be: the largest. `null` where one of them has none that can be so: 0 is
 * how it hides the size of another site's, and as many as were sent is what
 * it says of a coding it did not undo.
 */
export function sizeOf(told: readonly number[], packed: number): number | null {
  return told.length === 0 || told.some((size) => size === 0 || size === packed)
    ? null
    : Math.max(...told);
}

/** Waits for `asked` until the signal; `null` then, and where it fails. */
function until<T>(asked: Promise<T>, signal: AbortSignal): Promise<T | null> {
  return new Promise((resolve) => {
    const over = () => {
      resolve(null);
    };
    if (signal.aborted) {
      over();
    }
    signal.addEventListener('abort', over, { once: true });
    asked.then(resolve, over).finally(() => {
      signal.removeEventListener('abort', over);
    });
  });
}

/** Asks again and again, ever more rarely, until there is an answer or the signal comes. */
async function repeated<T>(ask: () => Promise<T | null>, signal: AbortSignal): Promise<T | null> {
  for (let pause = 5; !signal.aborted; pause *= 2) {
    const told = await until(ask(), signal);
    if (told !== null) {
      return told;
    }
    await sleep(pause, undefined, { signal }).catch(() => undefined);
  }
  return null;
}

/** What the driver's own side of a frame tells as another document is shown, or another address. */
interface Navigated {
  /** Whether it is a new document, and the request it came by: none for one the browser kept. */
  readonly newDocument?: { readonly request?: unknown };
  /** Why none came after all. */
  readonly error?: string;
}

/** A script's request that ended, or failed. */
interface Ended {
  /** See {@link lengthOf}. */
  readonly length: Promise<number | null>;
  /** Whether no redirect led to it. */
  readonly direct: boolean;
}

/** The document a frame shows, as far as its scripts' answers go. */
interface Shown {
  /**
   * The requests of its scripts that ended, or failed, by the digest of the
   * address each first asked for: under that one the browser lists the
   * answer, whichever address it was sent on to. `null` where some were not
   * kept.
   */
  readonly ended: Map<string, Ended[] | null>;
  /**
   * Whether they were kept from the document's beginning. They were not
   * where the browser brought a document back, which has the answers it got
   * before.
   */
  whole: boolean;
  /** The answer that brought it. */
  by: Response | null;
  /** Whether the browser was told to list their sizes ({@link LISTEN}). */
  listening: boolean;
  /**
   * Whether it is the one a frame begins with, `used` once a script asked for
   * something in it. What is asked for after the answer to the frame's first
   * navigation is that page's: the driver may tell of it before the page.
   */
  start: 'unused' | 'used' | null;
}

/** What the reads of one browser's bodies need. */
export interface BoundedBodiesParts {
  /** The entries of the browser's own HTTP cache (`cache2/entries` of the profile). */
  readonly cacheEntries: string;
  /** The turns every browser of the sidecar asks by, `together` bytes at a time. */
  readonly turns: Turns;
  /** Watches the browser's memory while its driver unpacks a body whose size the browser told. */
  readonly guard: Pick<BodyGuard, 'during'>;
  /** The sites where that ended a browser of the sidecar: a size told there is not believed. */
  readonly doubted: DoubtedSites;
  readonly log: EngineLog;
  readonly limits?: BodyLimits;
  /** How long the page is asked for a size, where not {@link SIZE_MS}. */
  readonly sizeMs?: number;
}

/**
 * Reads the bodies of a browser's answers with bounded memory. Firefox's
 * driver unpacks an answer whole, inside the browser, before anything can cut
 * it, so it is asked only for one whose size unpacked is known to be small.
 * A larger one, and one longer as sent than the driver keeps, is read from
 * the browser's own cache, from the disk, unpacked as a stream up to the
 * limit, where the entry is of that very answer. One that is neither is left
 * out.
 *
 * The size is what the browser tells the page of its answers, which are the
 * page's and its server's to make: a small one never speaks for a large one.
 * Each size told has to be of one answer the driver saw end, one to one.
 *
 * Nothing of it is a request, and nothing of it is the page's to see.
 */
export class BoundedBodies {
  private readonly closing = new AbortController();
  private readonly shown = new WeakMap<Frame, Shown>();
  private readonly kept = new WeakMap<Request, Ended>();
  /** The latest answer to a frame's navigation. */
  private readonly answered = new WeakMap<Frame, Response>();
  private readonly tabs = new WeakMap<Page, AbortController>();
  private readonly log = new AnswerLog();
  /**
   * The digests of addresses a script asked with `OPTIONS`: the browser tells
   * the page of these answers, and the driver nobody. `null` once there are
   * too many.
   */
  private untold: Set<string> | null = new Set();
  /** One body of this browser at a time stands in the line of all browsers. */
  private readonly own: Turns;
  /** Bodies the guard watches, and pictures, which take as much memory: never both. */
  private readonly watched = new Turns(WATCHED, TURN_HOLD_MS);
  private readonly limits: BodyLimits;
  private readonly sizeMs: number;
  private wanted = false;
  /** The pages that came short: told to the driver as failed (F516). */
  private readonly cut = new CutAnswers();
  /** The hosts of the addresses the running request names. */
  private visited: readonly string[] = [];

  constructor(private readonly parts: BoundedBodiesParts) {
    this.limits = parts.limits ?? BODY_LIMITS;
    this.sizeMs = parts.sizeMs ?? SIZE_MS;
    this.own = new Turns(1, READ_MS + TURN_HOLD_MS);
  }

  /** Hears every message of the browser before the driver does. */
  heard(message: DriverMessage): void {
    this.log.heard(message);
    this.cut.heard(message);
    const { method, params } = message;
    if (method !== 'Network.requestWillBeSent') {
      return;
    }
    const asked = params as {
      method?: string;
      url?: string;
      headers?: readonly { name: string }[];
    };
    if (
      asked.method === 'OPTIONS' &&
      // The browser's own question before a script's request is listed nowhere.
      asked.headers?.some(({ name }) => name.toLowerCase() === 'access-control-request-method') !==
        true
    ) {
      this.untold?.add(digest(withoutFragment(asked.url ?? '')));
      if ((this.untold?.size ?? 0) > UNTOLD_KEPT) {
        this.untold = null;
      }
    }
  }

  /** Hears which addresses the request that begins now goes to, whatever they lead to. */
  visits(addresses: readonly string[]): void {
    this.visited = addresses.flatMap(hostOf);
  }

  /**
   * Whether the bodies of answers to scripts are wanted from here on. Only
   * then does the browser list their sizes, from a document's first request
   * on: a page's own list may be full, or emptied, before the first answer
   * whose size matters.
   */
  want(wanted: boolean): void {
    this.wanted = wanted;
  }

  /**
   * Keeps what a tab's requests became. Heard from the driver, never from the page.
   *
   * @throws where the driver has not what this needs, so that no browser
   *   runs without it.
   */
  hear(page: Page): void {
    if (typeof eventsOf(page.mainFrame())?.on !== 'function') {
      throw new Error(
        'the driver is not the one Kage knows: it would not say which document an answer is of',
      );
    }
    this.shownBy(page.mainFrame());
    const closed = new AbortController();
    this.tabs.set(page, closed);
    page.on('close', () => {
      closed.abort();
    });
    page.on('request', (request) => {
      const frame = frameOf(request);
      if (frame === null) {
        return;
      }
      // From here on, so that no document of the frame is missed.
      const shown = this.shownBy(frame);
      if (isScripts(request)) {
        if (shown.start !== null && !this.answered.has(frame)) {
          shown.start = 'used';
        }
        this.goesOn(frame, request);
        if (this.wanted) {
          this.listenIn(frame);
        }
      }
    });
    const ends = (request: Request) => {
      this.keep(request);
    };
    page.on('requestfinished', ends);
    page.on('requestfailed', ends);
    page.on('response', (response) => {
      const frame = frameOf(response.request());
      if (frame !== null && response.request().isNavigationRequest()) {
        this.answered.set(frame, response);
      }
    });
  }

  /**
   * Has the browser draw its page for `work`, while its driver begins no body
   * the guard watches: what the picture takes is not the body's. It waits for
   * those under way, but not for long, and keeps its place before later ones.
   */
  async apart<T>(work: () => Promise<T>): Promise<T> {
    const turn = this.watched.take(WATCHED, this.closing.signal);
    try {
      await until(turn, AbortSignal.timeout(PICTURE_WAIT_MS));
      return await work();
    } finally {
      void turn.then((giveBack) => giveBack?.());
    }
  }

  /** Ends every wait: the browser is closed. */
  close(): void {
    this.closing.abort();
  }

  /**
   * The body of an answer once it ended, or its beginning of at least
   * `limit` bytes; `null` where it is left out.
   *
   * @throws where the driver has none, as its own `body()` does.
   */
  async read(response: Response, limit: number, given?: AbortSignal): Promise<ReadBody | null> {
    const request = response.request();
    const frame = frameOf(request);
    const tab = frame === null ? undefined : this.tabs.get(frame.page())?.signal;
    const isOver = () => wanted.aborted;
    const wanted: AbortSignal = AbortSignal.any(
      [this.closing.signal, tab, given].filter((signal) => signal !== undefined),
    );
    const named = (response.headers()['content-encoding'] ?? '')
      .split(',')
      .map((coding) => coding.trim().toLowerCase())
      .filter((coding) => coding !== '' && coding !== 'identity');
    const isDocument = request.isNavigationRequest();
    const document = frame === null ? null : this.shownBy(frame);
    if (named.length > 0 && frame !== null && !isDocument) {
      this.listenIn(frame);
    }
    const packed = await until(
      request.sizes().then((sizes) => sizes.responseBodySize),
      wanted,
    );
    if (isOver()) {
      return null;
    }
    const signal = AbortSignal.any([wanted, AbortSignal.timeout(READ_MS)]);
    const codings = codingsOf(named.join(','));
    const sites = [
      ...this.visited,
      ...(frame === null ? [] : hostOf(frame.page().mainFrame().url())),
    ];
    // The driver's own body, `weight` bytes unpacked at most, once it is its turn.
    const ask = async (weight: number, known: number | null = null): Promise<ReadBody | null> => {
      if (known !== null) {
        // Not in its turn, which other browsers wait for.
        (await this.watched.take(1, signal))?.();
      }
      const body = await this.inTurn(weight, signal, () =>
        // Only a size the browser listed may be another than what is unpacked.
        known === null ? response.body() : this.watch(response, known, sites, signal),
      );
      if (body === null && !isOver()) {
        this.leftOut(packed, known);
      }
      return body === null ? null : { body, size: body.byteLength };
    };
    const has = packed === null || packed <= DRIVER_KEEPS;
    if (
      // A page the browser kept, or a redirect: the driver refuses.
      (response.status() >= 300 && response.status() < 400) ||
      (has &&
        (named.length === 0 ||
          // One this knows nothing of (a dictionary's): the browser undid it, or its driver cannot.
          (codings === null && named.length === 1)))
    ) {
      return ask(Math.min(packed ?? DRIVER_KEEPS, DRIVER_KEEPS));
    }
    // Of an answer a service worker gave, the length is not the network's.
    const sent = packed === null || packed === 0 || response.fromServiceWorker() ? null : packed;
    // The driver undoes several codings one by one, each whole: what the
    // last one gives says nothing of those before it.
    const single = has && codings?.length === 1 ? codings[0] : undefined;
    if (sent !== null && single !== undefined && /^(gzip|deflate)$/.test(single)) {
      if (sent * DEFLATE_RATIO <= this.limits.whole) {
        return ask(sent * DEFLATE_RATIO);
      }
    }
    let size: number | null = null;
    if (sent !== null && codings !== null && frame !== null && document !== null) {
      const sizing =
        named.length === 0
          ? Promise.resolve(sent)
          : this.parts.doubted.hasOneOf(sites)
            ? Promise.resolve(null)
            : isDocument
              ? this.documentSize(frame, response, sent, signal)
              : this.answerSize(frame, document, request, sent, signal);
      const entryNow = this.entryOf(response, frame, sent);
      const finding =
        entryNow === null
          ? Promise.resolve(null)
          : repeated(entryNow, AbortSignal.any([signal, AbortSignal.timeout(ENTRY_MS)]));
      size = await Promise.race([
        sizing,
        // Where the entry is there, the size is only good to know.
        finding.then((entry) =>
          entry === null
            ? sizing
            : sleep(Math.min(SIZE_LEFT_MS, this.sizeMs), null, { signal }).catch(() => null),
        ),
      ]);
      if (single !== undefined && size !== null && size <= this.limits.whole) {
        return ask(size, size);
      }
      const entry = await finding;
      const body =
        entry === null ? null : await this.unpack(entry, sent, codings, limit + 1, signal);
      // Another may have taken its place before it was read. Once the browser
      // answers this, everything it told of until now was heard.
      const heard = body === null ? null : await until(frame.page().context().cookies(), signal);
      if (body !== null && heard !== null && (await entryNow?.()) === entry) {
        return {
          body: body.subarray(0, limit),
          // Of one that is cut the browser may still say how long it is.
          size:
            body.byteLength > limit
              ? Math.max(size ?? (await sizing) ?? 0, body.byteLength)
              : body.byteLength,
        };
      }
      if (single !== undefined && size !== null && size <= this.limits.uncached) {
        return ask(size, size);
      }
    }
    if (!isOver()) {
      this.leftOut(packed, size);
    }
    return null;
  }

  /**
   * The driver's own body, `known` bytes by what the browser told, with an eye
   * on its memory; `null` where a picture of the page took too long, or
   * another browser was ended for the site meanwhile.
   */
  private async watch(
    response: Response,
    known: number,
    sites: readonly string[],
    signal: AbortSignal,
  ): Promise<Buffer | null> {
    const giveBack = await this.watched.take(1, signal);
    try {
      return giveBack === null || this.parts.doubted.hasOneOf(sites)
        ? null
        : await this.parts.guard.during(
            known,
            () => response.body(),
            () => {
              this.parts.doubted.add(sites);
            },
          );
    } finally {
      giveBack?.();
    }
  }

  private leftOut(packed: number | null, size: number | null): void {
    this.parts.log.warn(
      { packed_bytes: packed, bytes: size },
      'a body is left out: it is larger than the browser is asked for, or its size unpacked is not known, and the browser’s cache does not hold it, or there was no time for it',
    );
  }

  /** Does `work` of `weight` bytes once it is its turn; `null` where none came in time. */
  private async inTurn<T>(
    weight: number,
    signal: AbortSignal,
    work: () => Promise<T>,
  ): Promise<T | null> {
    if (weight <= this.limits.small) {
      return work();
    }
    const giveBack = await this.own.take(1, signal);
    try {
      const giveBackAll = giveBack === null ? null : await this.parts.turns.take(weight, signal);
      try {
        return giveBackAll === null ? null : await work();
      } finally {
        giveBackAll?.();
      }
    } finally {
      giveBack?.();
    }
  }

  /** The beginning of a body from its entry in the cache; `null` where it does not decode. */
  private unpack(
    entry: string,
    packed: number,
    codings: readonly Coding[],
    limit: number,
    signal: AbortSignal,
  ): Promise<Buffer | null> {
    return this.inTurn(limit, signal, () => unpacked(entry, packed, codings, limit, signal));
  }

  /**
   * What looks for the entry of an answer in the browser's cache, and gives
   * `null` where there is none that is of this very answer
   * ({@link AnswerLog.isOf}); `null` for an answer the browser does not keep.
   */
  private entryOf(
    response: Response,
    frame: Frame,
    packed: number,
  ): (() => Promise<string | null>) | null {
    const request = response.request();
    if (
      request.method() !== 'GET' ||
      /\bno-store\b/i.test(response.headers()['cache-control'] ?? '')
    ) {
      return null;
    }
    const url = response.url();
    const began = request.timing().startTime;
    const keys = request.isNavigationRequest()
      ? cacheKeys(url)
      : answerKeys(url, frame.page().mainFrame().url());
    return () =>
      answerEntry(this.parts.cacheEntries, keys, packed, (entry, alone) =>
        this.log.isOf(url, began, entry, alone),
      );
  }

  /** Has the browser list the answers of the document a frame shows, once for each. */
  private listenIn(frame: Frame): void {
    const shown = this.shownBy(frame);
    if (!shown.listening) {
      shown.listening = true;
      frame.evaluate(LISTEN).catch(() => {
        shown.listening = false;
      });
    }
  }

  /** The unpacked size of the document a frame shows, where it is the one `response` brought. */
  private documentSize(
    frame: Frame,
    response: Response,
    packed: number,
    signal: AbortSignal,
  ): Promise<number | null> {
    return repeated(
      async () => {
        const told = await frame.evaluate<[string, number, number] | null>(DOCUMENT_SIZES);
        const own =
          told !== null &&
          told[1] === packed &&
          withoutFragment(told[0]) === withoutFragment(response.url()) &&
          this.shownBy(frame).by === response;
        return own ? sizeOf([told[2]], packed) : null;
      },
      AbortSignal.any([signal, AbortSignal.timeout(this.sizeMs)]),
    );
  }

  /**
   * The unpacked size of an answer to a script of `document`. One address may
   * have had several of the same length as sent: the largest counts, once
   * the browser told of just as many as the driver saw end, so that a small
   * one never speaks for a large one still being unpacked, nor for one whose
   * size it hides.
   */
  private answerSize(
    frame: Frame,
    document: Shown,
    request: Request,
    packed: number,
    signal: AbortSignal,
  ): Promise<number | null> {
    this.keep(request);
    const address = firstAddress(request);
    const key = digest(address);
    const expression = `globalThis.kageAnswers?.(${JSON.stringify(address)}, ${String(packed)}) ?? null`;
    const look = async () => {
      const told = await frame.evaluate<[number[], number, number, string] | null>(expression);
      const ended = document.ended.get(key);
      if (
        told === null ||
        !document.whole ||
        ended == null ||
        this.untold === null ||
        chainOf(request).some((each) => this.untold?.has(digest(withoutFragment(each.url()))))
      ) {
        return null;
      }
      const [sizes, all, empty, origin] = told;
      const lengths = await Promise.all(ended.map(({ length }) => length));
      const as = lengths.filter((length) => length === packed).length;
      const mayBe = lengths.filter((length) => length === null).length;
      // Of its own origin (a sandboxed document has none) the browser hides
      // no size: where it told of every answer, it told of this one, whatever
      // became of the others.
      const toldOfAll =
        all === ended.length &&
        sizes.length >= as &&
        ended.every(({ direct }) => direct) &&
        originOf(address) === origin;
      // The driver never hears of a request with `keepalive`, which the
      // browser lists: nothing may be hidden beside it, nor be one too many.
      if (empty > 0 || all > ended.length) {
        return null;
      }
      return this.shownBy(frame) === document && (sizes.length === as + mayBe || toldOfAll)
        ? sizeOf(sizes, packed)
        : null;
    };
    return repeated(
      async () => {
        const size = await look();
        if (size === null) {
          return null;
        }
        // The browser may list one that broke off before the driver says so.
        await sleep(SURE_MS, undefined, { signal }).catch(() => undefined);
        return (await look()) === size ? size : null;
      },
      AbortSignal.any([signal, AbortSignal.timeout(this.sizeMs)]),
    );
  }

  /** Keeps a script's request that ended, for the document its frame shows. */
  private keep(request: Request): void {
    const frame = frameOf(request);
    if (frame === null || this.kept.has(request) || !isScripts(request)) {
      return;
    }
    const one: Ended = {
      length: lengthOf(request),
      direct: request.redirectedFrom() === null,
    };
    this.kept.set(request, one);
    const { ended } = this.shownBy(frame);
    const address = digest(firstAddress(request));
    const before = ended.get(address);
    if (before === undefined) {
      if (ended.size < ANSWERS_KEPT) {
        ended.set(address, [one]);
      }
    } else if (before !== null) {
      before.push(one);
      if (before.length > SAME_KEPT) {
        ended.set(address, null);
      }
    }
  }

  /** A request that is the next of a redirected one: that one was no answer. */
  private goesOn(frame: Frame, request: Request): void {
    const before = request.redirectedFrom();
    const one = before === null ? undefined : this.kept.get(before);
    const ended = this.shownBy(frame).ended.get(digest(firstAddress(request)));
    if (one !== undefined && ended != null) {
      const at = ended.indexOf(one);
      if (at >= 0) {
        ended.splice(at, 1);
      }
    }
  }

  /**
   * The document a frame shows, another one with each it goes on to.
   * Which address change is a new document only the driver's own event says:
   * a page writes any address it likes. The name is private, and the driver
   * pinned to one version (playwright-core 1.62.1): a bump checks that it is
   * there still (ADR 0016), as {@link hear} does.
   */
  private shownBy(frame: Frame): Shown {
    const known = this.shown.get(frame);
    if (known !== undefined) {
      return known;
    }
    const first: Shown = {
      ended: new Map(),
      whole: true,
      by: null,
      listening: false,
      start: 'unused',
    };
    this.shown.set(frame, first);
    eventsOf(frame)?.on?.('navigated', ({ newDocument, error }) => {
      if (newDocument !== undefined && error === undefined) {
        const asked = newDocument.request !== undefined && newDocument.request !== null;
        const by = (asked ? this.answered.get(frame) : undefined) ?? null;
        const before = this.shown.get(frame);
        if (before?.start === 'unused') {
          // Whatever ended already is of the new one.
          Object.assign(before, { whole: asked, by, listening: false, start: null });
          return;
        }
        this.shown.set(frame, {
          ended: new Map(),
          // The first page of a frame may take over the window of the empty
          // one before it, and what the browser listed of its answers.
          whole: asked && before?.start !== 'used',
          by,
          listening: false,
          start: null,
        });
      }
    });
    return first;
  }
}

/** A request and those it was redirected from, the first one last. */
function chainOf(request: Request): Request[] {
  const chain = [request];
  for (let from = request.redirectedFrom(); from !== null; from = from.redirectedFrom()) {
    chain.push(from);
  }
  return chain;
}

/** The address a request first asked for, before any redirect. */
const firstAddress = (request: Request) => withoutFragment(chainOf(request).at(-1)?.url() ?? '');

/**
 * How many bytes the answer to a request that ended had as it was sent.
 * `null` where nobody knows what the browser tells of it: one that broke
 * off, one a service worker gave, and a redirect whose next request the
 * driver told nobody of (it keeps quiet about any `/favicon.ico`).
 */
async function lengthOf(request: Request): Promise<number | null> {
  try {
    const response = await request.response();
    return response === null ||
      request.failure() !== null ||
      response.fromServiceWorker() ||
      (response.status() >= 300 && response.status() < 400)
      ? null
      : (await request.sizes()).responseBodySize;
  } catch {
    return null;
  }
}

/** An address as it is kept: a page may make it as long as it likes. */
const digest = (address: string) => createHash('sha256').update(address).digest('base64');

/** The host of an address, where it has one. */
const hostOf = (address: string) =>
  URL.canParse(address) ? [new URL(address).hostname].filter((host) => host !== '') : [];

const originOf = (address: string) => (URL.canParse(address) ? new URL(address).origin : null);

/** Where the driver tells its own side of a frame what became of it. */
function eventsOf(frame: Frame) {
  return (
    frame as unknown as {
      _eventEmitter?: { on?(event: 'navigated', listener: (event: Navigated) => void): unknown };
    }
  )._eventEmitter;
}

/** Whether a script asked. */
const isScripts = (request: Request) => ['fetch', 'xhr'].includes(request.resourceType());

/** The frame a request came from; `null` for one without (a service worker's). */
function frameOf(request: Request): Frame | null {
  try {
    return request.frame();
  } catch {
    return null;
  }
}
