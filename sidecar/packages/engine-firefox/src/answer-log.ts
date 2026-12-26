/**
 * Which answer an entry of the browser's cache is of.
 *
 * An entry says the address it is of and how long it is, and another answer
 * of that address may be as long: one from before that was kept, where the
 * browser was asked not to keep this one, or one that came after it. So an
 * entry counts as an answer's only where nothing but that answer can have
 * made it.
 */
import { createHash } from 'node:crypto';

import type { DriverMessage } from '@kage/engine-core';

/** The lines of an answer's head that tell it from another of the same address. */
const MARKS = ['date', 'etag', 'last-modified', 'content-length', 'content-encoding'] as const;

/** One header line. */
interface Line {
  readonly name: string;
  readonly value: string;
}

/** An entry, as far as it tells which answer made it. */
export interface Made {
  /** The head the browser keeps with it. */
  readonly head: readonly Line[];
  /** When its file was made, in ms; 0 where the file system does not say. */
  readonly born: number;
}

/** One request, from what the browser tells its driver. */
interface Heard {
  /** The digest of its address. */
  readonly address: string;
  /** The driver's name for the tab that asked. */
  readonly tab: string | undefined;
  /** When it was heard of. */
  readonly heard: number;
  /** When it began, by the browser's own clock, in ms: known once it is answered. */
  began: number | null;
  /** Whether the browser's cache answered it, and no site. */
  cached: boolean | null;
  /** The digest of its {@link MARKS}. */
  marks: string | null;
  /** When it was heard to have ended, or its tab was closed. */
  ended: number | null;
}

/** The most requests kept: beyond them the oldest half is forgotten. */
const HEARD_KEPT = 16_384;

/** How much earlier than its request an entry may seem made: the clock of files is a little behind. */
const BEHIND_MS = 10;

/** How long after its answer ended an entry may still be made. */
const AFTER_MS = 1_000;

const digest = (text: string) => createHash('sha256').update(text).digest('base64');
const withoutFragment = (url: string) => url.split('#')[0] ?? '';

function marksOf(head: readonly Line[]): string {
  return digest(
    JSON.stringify(
      MARKS.map((mark) =>
        head.filter(({ name }) => name.toLowerCase() === mark).map(({ value }) => value.trim()),
      ),
    ),
  );
}

/** Whether a file made at `born` was made while the request was under way, or just after. */
function mayHaveMade(one: Heard, born: number): boolean {
  return (one.began ?? one.heard) - BEHIND_MS <= born && born <= (one.ended ?? Infinity) + AFTER_MS;
}

/** The requests of one browser, as its driver hears of them, from every tab. */
export class AnswerLog {
  /** By the driver's id, in the order they were heard of. */
  private readonly requests = new Map<string, Heard>();
  /** Until when one that was forgotten may have made an entry. */
  private forgotten = 0;
  /**
   * The digests of the addresses of those forgotten while they were under
   * way: any later entry may be theirs. `null` once there are too many.
   */
  private lost: Set<string> | null = new Set();

  constructor(
    private readonly kept = HEARD_KEPT,
    private readonly now: () => number = Date.now,
  ) {}

  /** Hears a message of the browser. */
  heard({ method, params, sessionId }: DriverMessage): void {
    if (method === 'Browser.detachedFromTarget') {
      // The browser says no more of what a closed tab had asked for.
      for (const one of this.requests.values()) {
        if (one.tab === params?.['sessionId']) {
          one.ended ??= this.now();
        }
      }
      return;
    }
    const told = (params ?? {}) as {
      requestId?: string;
      url?: string;
      redirectedFrom?: string;
      fromCache?: boolean;
      headers?: readonly Line[];
      timing?: { startTime?: number };
    };
    if (told.requestId === undefined) {
      return;
    }
    if (method === 'Network.requestWillBeSent') {
      // What was sent on, or asked again with the proxy's login, was no answer.
      this.requests.delete(told.redirectedFrom ?? '');
      this.requests.set(told.requestId, {
        address: digest(withoutFragment(told.url ?? '')),
        tab: sessionId,
        heard: this.now(),
        began: null,
        cached: null,
        marks: null,
        ended: null,
      });
      if (this.requests.size > this.kept) {
        this.forget();
      }
      return;
    }
    const one = this.requests.get(told.requestId);
    if (one === undefined) {
      return;
    }
    if (method === 'Network.responseReceived') {
      one.began = (told.timing?.startTime ?? NaN) / 1000;
      one.cached = told.fromCache ?? null;
      one.marks = marksOf(told.headers ?? []);
    } else if (method === 'Network.requestFinished' || method === 'Network.requestFailed') {
      one.ended = this.now();
    }
  }

  /**
   * Whether `entry` was made by the answer to the request for `url` that
   * began at `began`, or is the one that answered it from the cache, and no
   * other answer can have made it. Two whose heads say the same, one as long
   * as the other and both under way as it was made, are not told apart: it
   * is of neither.
   *
   * @param alone whether no other entry of the address is as long: the time of a file does not say which of two the cache answered with.
   */
  isOf(url: string, began: number, { head, born }: Made, alone = true): boolean {
    const address = digest(withoutFragment(url));
    const same = [...this.requests.values()].filter((one) => one.address === address);
    const [own, ...more] = same.filter((one) => one.began === began);
    const marks = marksOf(head);
    if (own === undefined || more.length > 0 || own.marks !== marks || born === 0) {
      return false;
    }
    if (own.cached !== false) {
      // What was there as the request began is what answered it: one that
      // takes an entry's place is another file. This may still be another kept
      // of the address, for requests without cookies say, where the site was
      // asked since, or so shortly before that what it answered had no file
      // yet. And where the site gave this very answer, that one made it.
      const at = same.indexOf(own);
      const given = same.filter((one) => one.cached !== true && (one.marks ?? marks) === marks);
      return (
        own.cached === true &&
        alone &&
        born <= began &&
        given.length < 2 &&
        given.every((one) => mayHaveMade(one, born)) &&
        began > this.forgotten &&
        this.lost?.has(address) === false &&
        same.every(
          (one, nth) =>
            one.cached === true || (nth < at && (one.ended ?? Infinity) + AFTER_MS <= began),
        )
      );
    }
    const makers = same.filter(
      (one) =>
        one.cached !== true &&
        // One that is not answered yet may say the same.
        (one.marks ?? marks) === marks &&
        mayHaveMade(one, born),
    );
    return (
      makers.length === 1 &&
      makers[0] === own &&
      born > this.forgotten &&
      this.lost?.has(address) === false
    );
  }

  private forget(): void {
    let left = this.requests.size - Math.floor(this.kept / 2);
    for (const [id, one] of this.requests) {
      if (left <= 0) {
        return;
      }
      left -= 1;
      this.requests.delete(id);
      if (one.cached === true) {
        continue;
      }
      if (one.ended !== null) {
        this.forgotten = Math.max(this.forgotten, one.ended + AFTER_MS);
      } else {
        this.lost?.add(one.address);
        if ((this.lost?.size ?? 0) > this.kept) {
          this.lost = null;
        }
      }
    }
  }
}
