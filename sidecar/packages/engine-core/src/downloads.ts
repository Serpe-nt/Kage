import { constants, watch, type FSWatcher } from 'node:fs';
import { lstat, open, readdir, rm } from 'node:fs/promises';
import path from 'node:path';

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

/** What Chrome adds to the name of a file while it writes it; Firefox writes it in its place. */
export const PARTIAL = '.crdownload';

/** How long the browser may take to give a file up. */
const CANCEL_MS = 5000;

/** How long a request waits, past its end, for its files to go; what takes longer goes on after it. */
const END_MS = 1000;

/**
 * What a file may hold that is no request's answer: the default of
 * `max_body_bytes`, whatever the request under way asks for. A caller who
 * wants the first 1000 bytes of a page must not make the browser drop
 * another file after 1000, which its site would see.
 */
export const OTHER_FILE_BYTES = DEFAULT_MAX_BODY_BYTES;

/**
 * How many files besides the answer a browser has at once, and what they
 * hold together: four of the longest. They lie in the sidecar's temporary
 * directory, which is memory in the image. Past either the oldest go.
 */
export const MOST_OTHER_FILES = 8;
export const OTHER_FILES_BYTES = 4 * OTHER_FILE_BYTES;

/**
 * How long a file is one the request may yet be answered with: the browser
 * begins to save it a moment before the load is known to have ended there.
 */
const UNCLAIMED_MS = 5000;

/** How long the driver may take to report a file that is there; one it never does is another tab's. */
const UNREPORTED_MS = 1000;

/**
 * How long a file must have stood still before the browser is asked whether
 * it broke off, and how many looks in a row must hear so.
 */
const QUIET_MS = 200;
const BROKEN_LOOKS = 2;

/** How long an unreported file may stand still: nothing tells when it is whole. */
const STANDS_STILL_MS = 60_000;

/** A file the browser saves, as an engine hands it over. */
export interface SavedFile {
  /** What the driver calls this file, and no other of this browser; empty where unknown. */
  readonly id: string;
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
      /** `failed`: the browser broke it off, as a connection that ended early does. */
      readonly why: Extract<MissingReason, 'timeout' | 'not_kept' | 'download_held'> | 'failed';
      readonly name: string | null;
    };

interface Kept {
  readonly file: SavedFile;
  /** When it began. */
  readonly since: number;
  /** What the request it began in takes of a file. */
  readonly limit: number;
  /**
   * `under_way` until the browser is done with it; `cut` once its first
   * bytes were taken, `given_up` where it is not to be had for the bounds.
   */
  state: 'under_way' | 'whole' | 'cut' | 'failed' | 'given_up';
  /** Whether no request can be answered with it any more: it is removed as it ends. */
  passing: boolean;
  /** Whether it is the one a request waits for. */
  answer: boolean;
  /** Whether the browser said that it broke off once no request waited for it (F581). */
  brokeOff: boolean;
  /** How much of it was there at the last look, and since when. */
  bytes: number;
  grew: number;
  /** Its first bytes, once it was cut. */
  head: Buffer | null;
}

/** What the tests make smaller. */
export interface DownloadBounds {
  readonly each: number;
  readonly together: number;
  readonly most: number;
  readonly unreportedMs: number;
  readonly quietMs: number;
  readonly standsStillMs: number;
}

/** The directory a browser saves into, and how it is told to give up a file it has there. */
export interface DownloadPlace {
  readonly directory: string;
  cancel(id: string): Promise<unknown>;
  /**
   * The tab in whose window the browser says that a file it saves broke
   * off, while its driver tells nothing of it (Firefox, F389); `null` where
   * it says nothing, or nobody can tell. It never throws. An engine without
   * it has a driver that tells at once.
   */
  brokeOff?(): Promise<object | null>;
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
async function within(work: Promise<unknown>, ms: number): Promise<boolean> {
  let timer: NodeJS.Timeout | undefined;
  const over = new Promise<boolean>((resolve) => {
    timer = setTimeout(() => {
      resolve(false);
    }, ms);
  });
  const settled = work.then(
    () => true,
    () => true,
  );
  const inTime = await Promise.race([settled, over]);
  clearTimeout(timer);
  return inTime;
}

/**
 * The files one browser saves (F225): the one that answered a request is
 * read from the browser's own download, which asked the site once, and none
 * stays on the disk.
 *
 * - The file a request waits for is given up at the request's
 *   `max_file_bytes`, its first bytes kept, and when the request is over.
 * - Any other goes on, as it does for a person who does not look, up to
 *   bounds that no request changes, and is removed as it ends.
 * - A request gets a file that began in it, known by the driver's id, and
 *   never one an earlier request left.
 */
export class Downloads {
  private readonly kept = new Set<Kept>();
  private readonly bounds: DownloadBounds;
  /** The most bytes the request under way takes of a file; `null` between requests. */
  private limit: number | null = null;
  /** Whether the file that answered the request under way is known: no other is the answer then. */
  private claimed = false;
  /** Whether something came into the directory since the last look began. */
  private stirred = false;
  /** Whether the browser went on with a file it was told to give up. */
  private unstoppable = false;
  private timer: NodeJS.Timeout | null = null;
  private looking = false;
  private watcher: FSWatcher | null = null;
  /** How many looks in a row the browser said that a file broke off (F389). */
  private broken = 0;
  /**
   * The tab an earlier request's file left that message in: it stays there
   * over the pages that come after, and says nothing of their files.
   */
  private leftIn: object | null = null;
  /** The files in the directory the driver has not reported, and when each was first seen. */
  private readonly unreported = new Map<string, number>();

  constructor(
    private readonly log: EngineLog,
    private readonly place: DownloadPlace | null = null,
    bounds: Partial<DownloadBounds> = {},
  ) {
    this.bounds = {
      each: OTHER_FILE_BYTES,
      together: OTHER_FILES_BYTES,
      most: MOST_OTHER_FILES,
      unreportedMs: UNREPORTED_MS,
      quietMs: QUIET_MS,
      standsStillMs: STANDS_STILL_MS,
      ...bounds,
    };
    if (place !== null) {
      // The driver reports no file of a tab it has not reported.
      const unwatched = (error: unknown) => {
        this.log.warn({ err: error }, 'the directory of the saved files is not watched');
      };
      try {
        this.watcher = watch(place.directory, { persistent: false }, () => {
          this.stirred = true;
          this.wake();
        });
        this.watcher.on('error', unwatched);
      } catch (error) {
        unwatched(error);
      }
    }
  }

  /** How many files are not done with. */
  get size(): number {
    return this.kept.size;
  }

  /** Whether a file under way stands still: it pauses, or it broke off and the driver does not tell (F390). */
  get still(): boolean {
    return this.standing().length > 0;
  }

  /**
   * Why the browser is to be replaced: it went on writing a file it was told
   * to give up, which nothing bounds any more.
   */
  get worn(): string | null {
    return this.unstoppable ? 'a file was not given up' : null;
  }

  /** A request begins, which takes `maxBytes` of a file. */
  begin(maxBytes: number): void {
    this.limit = maxBytes;
    this.claimed = false;
  }

  /** The browser began to save a file. */
  began(file: SavedFile): void {
    for (const kept of this.kept) {
      if (kept.file.id === file.id && kept.file.url === '') {
        // Taken for one that is never reported.
        this.kept.delete(kept);
      }
    }
    this.add(file, this.limit === null);
  }

  /**
   * The file the request under way was answered with, once it came whole or
   * was cut, or why it cannot be had by `until`. One whose bytes are not
   * `wanted` is only named, and goes on as any other.
   *
   * @param answer its address, and the driver's id of it once that is known:
   *   Chrome's debugger names a file before the driver reports it.
   */
  async read(
    answer: { readonly address: string; id(): string | null },
    until: number,
    signal?: AbortSignal,
    wanted = true,
  ): Promise<FileRead> {
    const over = () => Date.now() >= until || signal?.aborted === true;
    const begins = Date.now() + BEGIN_MS;
    let kept = this.find(answer);
    while (kept === null) {
      if (over() || Date.now() >= begins) {
        return { data: null, why: 'download_held', name: null };
      }
      await new Promise((resolve) => setTimeout(resolve, LOOK_MS / 2));
      kept = this.find(answer);
    }
    const name = shownName(kept.file.name);
    kept.answer = wanted;
    this.claimed = true;
    if (!wanted) {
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
      return { data: null, why: 'failed', name };
    }
    if (kept.head !== null) {
      return { data: kept.head, bytes: kept.bytes, name };
    }
    const whole = state() === 'whole' ? await readHead(kept.file.places, kept.limit + 1) : null;
    return whole === null ? { data: null, why: 'not_kept', name } : { ...whole, name };
  }

  /** The request is over: its answer is given up, and what else is whole goes. */
  async end(): Promise<void> {
    this.limit = null;
    const gone = Promise.all(
      [...this.kept].map(async (kept) => {
        kept.passing = true;
        kept.head = null;
        if (kept.state !== 'under_way') {
          await this.drop(kept);
        } else if (kept.answer) {
          // Its time may have ended before anybody could tell that it broke off.
          this.leftIn = (await this.place?.brokeOff?.()) ?? this.leftIn;
          await this.giveUp(kept);
        }
      }),
    );
    await within(gone, END_MS);
  }

  /** The browser is gone: so is every file, and the directory. */
  async close(): Promise<void> {
    this.stop();
    this.watcher?.close();
    this.watcher = null;
    await Promise.all([...this.kept].map((kept) => this.drop(kept)));
    if (this.place !== null) {
      await rm(this.place.directory, { recursive: true, force: true }).catch((error: unknown) => {
        this.log.warn({ err: error }, 'the directory of the saved files could not be removed');
      });
    }
  }

  private add(file: SavedFile, passing: boolean): void {
    const now = Date.now();
    const kept: Kept = {
      file,
      since: now,
      limit: this.limit ?? this.bounds.each,
      state: 'under_way',
      passing,
      answer: false,
      brokeOff: false,
      bytes: 0,
      grew: now,
      head: null,
    };
    this.unreported.delete(file.id);
    this.kept.add(kept);
    void file.ended.catch(() => false).then((whole) => this.ended(kept, whole));
    this.wake();
  }

  private wake(): void {
    this.timer ??= setInterval(() => void this.look(), LOOK_MS).unref();
  }

  /** The file a request is answered with: one that began in it, by the driver's id where that is known. */
  private find(answer: { readonly address: string; id(): string | null }): Kept | null {
    const id = answer.id();
    const plain = (url: string) => url.split('#')[0];
    const found = [...this.kept].filter(
      (kept) =>
        !kept.passing &&
        (id === null ? plain(kept.file.url) === plain(answer.address) : kept.file.id === id),
    );
    return found.at(-1) ?? null;
  }

  /** The browser is done with a file. */
  private async ended(kept: Kept, whole: boolean): Promise<void> {
    if (whole && !kept.passing && kept.state === 'under_way') {
      // Its last bytes may have come since the last look.
      await this.measure(kept);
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

  /** Whether the request under way may yet be answered with a file. */
  private mayAnswer(kept: Kept): boolean {
    return !this.claimed && !kept.passing && Date.now() - kept.since < UNCLAIMED_MS;
  }

  /** What a file may hold now. */
  private most(kept: Kept): number {
    if (kept.answer) {
      return kept.limit;
    }
    return this.mayAnswer(kept) ? Math.max(kept.limit, this.bounds.each) : this.bounds.each;
  }

  /** Looks at the files there are, and gives up those that are too long or too many. */
  private async look(): Promise<void> {
    if (this.looking) {
      return;
    }
    this.looking = true;
    this.stirred = false;
    try {
      await this.findUnreported();
      const underWay = [...this.kept].filter((kept) => kept.state === 'under_way');
      await Promise.all(underWay.map((kept) => this.measure(kept)));
      for (const kept of underWay) {
        if (kept.state !== 'under_way' || kept.bytes <= this.most(kept)) {
          continue;
        }
        if ((kept.answer || this.mayAnswer(kept)) && (await this.takeHead(kept))) {
          void this.giveUp(kept);
        } else if (!kept.answer) {
          this.refuse(kept);
        }
        // Else it moved to its other place as it was read: it has ended.
      }
      await this.seeBroken();
      this.holdToBounds();
      const runs = [...this.kept].some(
        (kept) => kept.state === 'under_way' || (kept.state === 'cut' && !kept.answer),
      );
      // The directory may have stirred while this looked.
      const stirred = (): boolean => this.stirred;
      if (!runs && this.unreported.size === 0 && !stirred()) {
        this.stop();
      }
    } catch (error) {
      this.log.warn({ err: error }, 'the files the browser saves could not be looked at');
    } finally {
      this.looking = false;
    }
  }

  /**
   * Ends the file a request waits for where it broke off and the driver does
   * not tell: Firefox tells its driver only once a person closed the message
   * it shows of it, and the request would wait until its time is over
   * (F389). A file that only stands still is no broken one. Nothing is said
   * while any other file is under way, which the message may be of, nor
   * where the message is one an earlier file left in the same tab.
   *
   * Between requests the same is looked for of a file nobody waits for: the
   * driver has it under way for good, and no later message would be told
   * from its (F581). It is only marked: what closes the message goes by the
   * files under way.
   */
  private async seeBroken(): Promise<void> {
    const only = (): Kept | null => {
      const [kept, ...others] = [...this.kept].filter(
        ({ state, brokeOff }) => state === 'under_way' && !brokeOff,
      );
      const wanted = kept?.answer === true || this.limit === null;
      return kept !== undefined && wanted && others.length === 0 && this.unreported.size === 0
        ? kept
        : null;
    };
    const kept = only();
    const tab =
      kept !== null && this.standing().includes(kept) ? await this.place?.brokeOff?.() : null;
    if (kept === null || tab == null || tab === this.leftIn || only() !== kept) {
      this.broken = 0;
      return;
    }
    this.broken += 1;
    if (this.broken < BROKEN_LOOKS) {
      return;
    }
    this.broken = 0;
    this.leftIn = tab;
    if (!kept.answer) {
      kept.brokeOff = true;
      return;
    }
    kept.state = 'failed';
    void this.giveUp(kept);
  }

  /** The files the driver reported that are under way and did not grow for a while. */
  private standing(): Kept[] {
    return [...this.kept].filter(
      (kept) =>
        kept.state === 'under_way' &&
        kept.file.url !== '' &&
        Date.now() - kept.grew >= this.bounds.quietMs,
    );
  }

  /** Gives up the oldest of the files that are not the answer while they are too many or too large together. */
  private holdToBounds(): void {
    const others = [...this.kept].filter(
      (kept) => !kept.answer && kept.state !== 'failed' && kept.state !== 'given_up',
    );
    // What each has on the disk, or of its first bytes in memory.
    const held = (kept: Kept) => kept.head?.length ?? kept.bytes;
    let many = others.length;
    let together = others.reduce((sum, kept) => sum + held(kept), 0);
    // The latest may be the answer of the request under way.
    const latest = others.at(-1);
    for (const kept of others) {
      const mayAnswer = this.mayAnswer(kept);
      const over = many > this.bounds.most || together > this.bounds.together;
      if ((over && !(kept === latest && mayAnswer)) || (kept.state === 'cut' && !mayAnswer)) {
        many -= 1;
        together -= held(kept);
        this.refuse(kept);
      }
    }
  }

  /**
   * Finds the files the driver never reports, a tab's it does not report
   * either (one a page opened with no opener): they are held to the same
   * bounds, and one that stands still is taken for whole.
   */
  private async findUnreported(): Promise<void> {
    const { place } = this;
    if (place === null) {
      return;
    }
    const there = new Set(
      (await readdir(place.directory).catch(() => [])).map((name) => name.split('.')[0] ?? ''),
    );
    // No name a driver draws.
    there.delete('');
    const known = new Set([...this.kept].map((kept) => kept.file.id));
    for (const id of this.unreported.keys()) {
      if (!there.has(id)) {
        this.unreported.delete(id);
      }
    }
    const now = Date.now();
    for (const id of there) {
      if (known.has(id)) {
        continue;
      }
      const since = this.unreported.get(id) ?? now;
      this.unreported.set(id, since);
      if (now - since < this.bounds.unreportedMs) {
        continue;
      }
      let settle: (whole: boolean) => void = () => undefined;
      const ended = new Promise<boolean>((resolve) => (settle = resolve));
      const at = path.join(place.directory, id);
      this.add(
        {
          id,
          url: '',
          name: '',
          places: [at, `${at}${PARTIAL}`],
          ended,
          cancel: async () => {
            await place.cancel(id);
            settle(false);
          },
        },
        true,
      );
    }
    for (const kept of this.kept) {
      const still = now - kept.grew >= this.bounds.standsStillMs;
      if (kept.file.url === '' && kept.state === 'under_way' && still) {
        this.refuse(kept);
      }
    }
  }

  private async measure(kept: Kept): Promise<void> {
    for (const place of kept.file.places) {
      const found = await lstat(place).catch(() => null);
      if (found?.isFile() === true) {
        if (found.size !== kept.bytes) {
          kept.bytes = found.size;
          kept.grew = Date.now();
        }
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

  /** Gives up a file nobody waits for. */
  private refuse(kept: Kept): void {
    const runs = kept.state === 'under_way';
    kept.state = 'given_up';
    kept.head = null;
    void (runs ? this.giveUp(kept) : this.remove(kept));
  }

  /** Has the browser give a file up; {@link ended} hears of it. */
  private async giveUp(kept: Kept): Promise<void> {
    await within(kept.file.cancel(), CANCEL_MS);
    if (!(await within(kept.file.ended, CANCEL_MS))) {
      // Still being written: a name taken from it now would hide it. It goes
      // when it ends, or with its browser.
      this.unstoppable = true;
      this.log.warn({}, 'the browser did not give up a file it saves');
      return;
    }
    await (kept.passing ? this.drop(kept) : this.remove(kept));
  }

  private async drop(kept: Kept): Promise<void> {
    await this.remove(kept);
    this.kept.delete(kept);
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
