import { constants } from 'node:fs';
import { lstat, open, rm } from 'node:fs/promises';

import { DEFAULT_MAX_BODY_BYTES, MAX_FILE_NAME_LENGTH, type MissingReason } from '@kage/contract';

import type { EngineLog } from './engine.js';

/**
 * How often the files under way are looked at. A file is cut at its limit
 * when a look finds it longer, so it may have grown by what came in one.
 */
const LOOK_MS = 100;

/**
 * How long a file the browser was sent to is waited for to begin: Chrome's
 * debugger names one before the driver does, and one Chrome holds back for
 * the person to decide on never begins.
 */
const BEGIN_MS = 5000;

/** How long the browser may take to give a file up. */
const CANCEL_MS = 5000;

/**
 * How many files of one request are kept until it is over: the one that
 * answers it is among the first. Of further ones nothing is kept.
 */
const MOST_KEPT = 4;

/**
 * How much the files of a browser may hold together before those no request
 * waits for are given up: they lie in the sidecar's temporary directory,
 * which is memory in the image.
 */
const TOGETHER_BYTES = 256 * 1024 * 1024;

/** A file the browser saves, as an engine hands it over. */
export interface SavedFile {
  /** The address it came from. */
  readonly url: string;
  /** The name the site gives it: its words, never a place on a disk. */
  readonly name: string;
  /**
   * Where the browser keeps it, whole and while it is written: names the
   * driver drew. Empty where the driver does not say.
   */
  readonly places: readonly string[];
  /** Settles once the browser is done with it: whether it came whole. */
  readonly ended: Promise<boolean>;
  /** Has the browser give it up, as a person who cancels it does. */
  cancel(): Promise<unknown>;
}

/** What came of the file that answered a request. */
export type FileRead =
  | {
      /** The file, or its first `maxBytes` and one more byte. */
      readonly data: Buffer;
      /** How much of it the browser had written: its size, unless it was cut. */
      readonly bytes: number;
      readonly name: string | null;
    }
  | {
      readonly data: null;
      readonly why: MissingReason;
      readonly name: string | null;
    };

interface Kept {
  readonly file: SavedFile;
  /** Its bytes over this are not taken. */
  readonly limit: number;
  /** `under_way` until the browser is done with it or its first bytes were taken. */
  state: 'under_way' | 'whole' | 'cut' | 'failed';
  /** Whether nobody reads it: it is removed as soon as it ended. */
  passing: boolean;
  /** Whether it is the one a request waits for. */
  answer: boolean;
  /** How much of it was there at the last look. */
  bytes: number;
  /** Its first bytes, once it was cut. */
  head: Buffer | null;
}

/** Characters that end a line, control a terminal or turn the direction of a text around. */
const NOT_IN_A_NAME = /[\p{Cc}\p{Cs}\u200e\u200f\u202a-\u202e\u2028\u2029\u2066-\u2069]/gu;

/** The name a site gave a file, as text to show; `null` where nothing is left of it. */
export function shownName(name: string): string | null {
  const whole = name.replace(NOT_IN_A_NAME, '');
  // A character of two units is not cut in half.
  const cut = whole.slice(0, MAX_FILE_NAME_LENGTH).replace(/[\ud800-\udbff]$/, '');
  return cut === '' ? null : cut;
}

/**
 * The first `most` bytes of a file at one of `places` and how long it is;
 * `null` where there is none. Nothing but a regular file is read, and no
 * link is followed.
 */
async function readHead(
  places: readonly string[],
  most: number,
): Promise<{ data: Buffer; bytes: number } | null> {
  for (const place of places) {
    const handle = await open(
      place,
      constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK,
    ).catch(() => null);
    if (handle === null) {
      continue;
    }
    try {
      const found = await handle.stat();
      if (!found.isFile()) {
        continue;
      }
      const data = Buffer.alloc(Math.min(found.size, most));
      let read = 0;
      while (read < data.length) {
        const { bytesRead } = await handle.read(data, read, data.length - read, read);
        if (bytesRead === 0) {
          break;
        }
        read += bytesRead;
      }
      return { data: data.subarray(0, read), bytes: Math.max(found.size, read) };
    } finally {
      await handle.close();
    }
  }
  return null;
}

/** Ends with `work`, or after `ms` without it; never fails. */
async function within(work: Promise<unknown>, ms: number): Promise<void> {
  let timer: NodeJS.Timeout | undefined;
  await Promise.race([
    work.catch(() => undefined),
    new Promise((resolve) => (timer = setTimeout(resolve, ms))),
  ]);
  clearTimeout(timer);
}

/**
 * The files one browser saves (F225): the one that answered a request is
 * read from the browser's own download, which asked the site once, and none
 * stays on the disk.
 *
 * - A file longer than its request's `max_body_bytes` is given up there,
 *   its first bytes kept for the request that waits for it.
 * - The file a request waits for is given up when the request is over.
 * - Any other goes on, as it does for a person who does not look, up to the
 *   same limit, and is removed as it ends.
 */
export class Downloads {
  private readonly kept = new Set<Kept>();
  /** The most bytes the request under way takes of a file; `null` between requests. */
  private limit: number | null = null;
  private timer: NodeJS.Timeout | null = null;
  private looking = false;

  /**
   * @param limit the most bytes taken of a file no request set a limit for.
   */
  constructor(
    private readonly log: EngineLog,
    private readonly unasked: number = DEFAULT_MAX_BODY_BYTES,
  ) {}

  /** How many files are not done with. */
  get size(): number {
    return this.kept.size;
  }

  /** A request begins, which takes `maxBytes` of a file. */
  begin(maxBytes: number): void {
    this.limit = maxBytes;
  }

  /** The browser began to save a file. */
  began(file: SavedFile): void {
    const waitedFor = [...this.kept].filter((kept) => !kept.passing).length;
    const kept: Kept = {
      file,
      limit: this.limit ?? this.unasked,
      state: 'under_way',
      passing: this.limit === null || waitedFor >= MOST_KEPT,
      answer: false,
      bytes: 0,
      head: null,
    };
    this.kept.add(kept);
    void file.ended.catch(() => false).then((whole) => this.ended(kept, whole));
    this.timer ??= setInterval(() => void this.look(), LOOK_MS).unref();
  }

  /**
   * The file the browser saves from `address`, once it came whole or was
   * cut, or why it cannot be had by `until`. The latest one where the
   * browser saved more than one from there.
   */
  async read(address: string, until: number, signal?: AbortSignal): Promise<FileRead> {
    const over = () => Date.now() >= until || signal?.aborted === true;
    const begins = Date.now() + BEGIN_MS;
    let kept = this.from(address);
    while (kept === null) {
      if (over() || Date.now() >= begins) {
        return { data: null, why: over() ? 'timeout' : 'download_held', name: null };
      }
      await new Promise((resolve) => setTimeout(resolve, LOOK_MS / 2));
      kept = this.from(address);
    }
    kept.answer = true;
    const name = shownName(kept.file.name);
    if (kept.passing) {
      return { data: null, why: 'not_kept', name };
    }
    // `Kept.state` changes while this waits.
    const state = () => kept.state;
    while (state() === 'under_way') {
      if (over()) {
        return { data: null, why: 'timeout', name };
      }
      await new Promise((resolve) => setTimeout(resolve, LOOK_MS / 2));
    }
    if (state() === 'failed') {
      return { data: null, why: 'download_failed', name };
    }
    if (kept.head !== null) {
      return { data: kept.head, bytes: kept.bytes, name };
    }
    const whole = await readHead(kept.file.places, kept.limit + 1);
    return whole === null ? { data: null, why: 'not_kept', name } : { ...whole, name };
  }

  /** The request is over: what nobody reads any more goes. */
  async end(): Promise<void> {
    this.limit = null;
    await Promise.all(
      [...this.kept].map(async (kept) => {
        kept.passing = true;
        kept.head = null;
        if (kept.state !== 'under_way') {
          await this.drop(kept);
        } else if (kept.answer) {
          await this.giveUp(kept);
        }
      }),
    );
  }

  /** The browser is gone: so is every file. */
  async close(): Promise<void> {
    this.stop();
    await Promise.all([...this.kept].map((kept) => this.drop(kept)));
  }

  private from(address: string): Kept | null {
    const plain = (url: string) => url.split('#')[0];
    const found = [...this.kept].filter((kept) => plain(kept.file.url) === plain(address));
    return found.at(-1) ?? null;
  }

  /** The browser is done with a file. */
  private async ended(kept: Kept, whole: boolean): Promise<void> {
    if (whole && !kept.passing && kept.state === 'under_way') {
      // Its last bytes may have come since the last look.
      await this.measure(kept);
      if (kept.bytes > kept.limit) {
        await this.takeHead(kept);
      }
    }
    // A request that ended meanwhile left it to be removed here, and one that
    // was cut keeps its first bytes.
    if (kept.state === 'under_way') {
      kept.state = whole ? 'whole' : 'failed';
    }
    if (kept.passing) {
      await this.drop(kept);
    } else if (kept.state !== 'whole') {
      await this.remove(kept);
    }
  }

  /** Looks at the files under way, and gives up those that are too long. */
  private async look(): Promise<void> {
    if (this.looking) {
      return;
    }
    this.looking = true;
    try {
      const underWay = [...this.kept].filter((kept) => kept.state === 'under_way');
      if (underWay.length === 0) {
        this.stop();
        return;
      }
      await Promise.all(underWay.map((kept) => this.measure(kept)));
      let together = [...this.kept].reduce((sum, kept) => sum + kept.bytes, 0);
      for (const kept of underWay) {
        if (kept.state !== 'under_way') {
          continue;
        }
        if (kept.bytes > kept.limit) {
          // Where it moved to its other place as it was read, it has ended.
          if (kept.passing || (await this.takeHead(kept))) {
            await this.giveUp(kept);
          }
        } else if (kept.passing && together > TOGETHER_BYTES) {
          together -= kept.bytes;
          await this.giveUp(kept);
        }
      }
    } catch (error) {
      this.log.warn({ err: error }, 'the files the browser saves could not be looked at');
    } finally {
      this.looking = false;
    }
  }

  private async measure(kept: Kept): Promise<void> {
    for (const place of kept.file.places) {
      const found = await lstat(place).catch(() => null);
      if (found?.isFile() === true) {
        kept.bytes = found.size;
        return;
      }
    }
  }

  /** Keeps the first bytes of a file longer than its limit; `false` where they are not there. */
  private async takeHead(kept: Kept): Promise<boolean> {
    const head = await readHead(kept.file.places, kept.limit + 1);
    if (head === null || head.data.length <= kept.limit) {
      return false;
    }
    kept.head = head.data;
    kept.bytes = head.bytes;
    kept.state = 'cut';
    return true;
  }

  /** Has the browser give a file up; {@link ended} hears of it. */
  private async giveUp(kept: Kept): Promise<void> {
    await within(kept.file.cancel(), CANCEL_MS);
    await within(kept.file.ended, CANCEL_MS);
    await (kept.passing ? this.drop(kept) : this.remove(kept));
  }

  private async drop(kept: Kept): Promise<void> {
    this.kept.delete(kept);
    await this.remove(kept);
  }

  private async remove(kept: Kept): Promise<void> {
    await Promise.all(
      kept.file.places.map((place) =>
        rm(place, { force: true }).catch((error: unknown) => {
          this.log.warn({ err: error }, 'a file the browser saved could not be removed');
        }),
      ),
    );
  }

  private stop(): void {
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }
}
