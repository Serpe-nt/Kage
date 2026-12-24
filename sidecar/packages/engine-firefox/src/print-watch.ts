import { randomBytes } from 'node:crypto';
import {
  closeSync,
  existsSync,
  fstatSync,
  openSync,
  readdirSync,
  read as readDescriptor,
  watch,
  type FSWatcher,
} from 'node:fs';
import { rm } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { promisify } from 'node:util';

import type { BrowserContext, Frame, Page } from 'playwright-core';

import { PRINTED_FILE, PRINT_FILE } from './print-dir.js';

/** How long a document may take to say that it listens again. */
const ARM_LIMIT_MS = 1_000;
/** How long the word of a document that went may take to come. */
const GONE_LIMIT_MS = 300;
/**
 * How long the browser may take to have a script for every new document:
 * until each open tab's process took note, some 0.2 s at most as measured.
 * Only a tab that waits for its first document never does, and none is open
 * then, so that this is for a machine that is held up.
 */
const TAKE_LIMIT_MS = 5_000;

/** What every document's word begins with, whichever browser it is of. */
const TOLD = /^kage-print-[0-9a-f]{24} /;

const readAt = promisify(readDescriptor);

/** Whether `work` was done within the time; `false` where it failed, too. What is late is left to itself. */
export async function endsWithin(work: Promise<unknown>, ms: number): Promise<boolean> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<false>((resolve) => {
    timer = setTimeout(resolve, ms, false);
  });
  const done = work.then(
    () => true,
    () => false,
  );
  try {
    return await Promise.race([done, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** What a document that listens says of itself. */
interface Listening {
  /** Its name here; a page cannot read it. */
  readonly id: string;
  /** Whether it has a frame nobody hears ({@link BrowserPrints.deaf}). */
  readonly deaf: boolean;
  readonly list: readonly PrintEvent[];
  /** Whether it had stopped to listen as it was asked, and may have printed unheard. */
  readonly dropped: boolean;
}

/** What one document told of one print: the print of a page reaches every frame below it, too. */
interface Told {
  readonly document: string;
  readonly at: number;
  /** Its place among all that was told. */
  readonly begin: number;
  /** The place of its `afterprint`; `null` before that. */
  end: number | null;
  /** Whether it is known to be the print of a page around it. Never taken back. */
  covered: boolean;
}

/** A print as the document it is of saw it. */
export interface PrintEvent {
  /** When its `beforeprint` was, in the document's clock, which is the machine's. */
  readonly at: number;
  /** Whether it came while the document handled a `p` key: its own print then, not the shortcut's. */
  readonly inKey: boolean;
}

/** The file of one print, held open: another print's that lands over it changes nothing here. */
export interface PrintedFile {
  /** Whether Firefox is done with it: it has its temporary name no more. */
  done(): boolean;
  /** What is in it. */
  read(): Promise<Buffer>;
}

/** What a {@link PdfPrinter} asks of the browser's prints. */
export interface BrowserPrints {
  /** Makes every document tell of its prints, one that forgot to (`document.open()`) too. Whether every tab answered in time. */
  arm(): Promise<boolean>;
  /**
   * When each print began that a document of the browser told of, whichever
   * tab or frame it is in. One told of by a frame counts as another print
   * until it is known to be that of the page around it, which
   * {@link BrowserPrints.arm} helps to learn.
   */
  readonly heard: readonly number[];
  /**
   * Whether a document had a frame that may print unheard. Firefox gives a
   * cross-origin frame of a cross-origin isolated page a process of its
   * own, and the driver sees nothing of it. Looked at before the keys, as
   * the page answers after them, and as a page goes; never `false` again.
   */
  readonly deaf: boolean;
  /**
   * Whether a tab is there, or was since this listens, whose prints may be
   * another request's: they may go unheard. Looked at before the keys and as
   * a print's file is judged.
   */
  readonly strangers: boolean;
  /**
   * Whether a document may have printed unheard since this listens, as
   * {@link BrowserPrints.arm} last saw it: one that listened no more
   * (`document.open()` drops every listener), one that went without its word
   * that it still did, or a tab that went. Its print may still wait for
   * images, however long ago it began (F345).
   */
  readonly lapsed: boolean;
  /**
   * Whether {@link BrowserPrints.lapsed} is the open page's own doing: only
   * the page or frames of it wrote themselves anew, which they would do in
   * another browser too (F405). `false` where a page before it in the tab,
   * another tab or a document that does not answer may be why.
   */
  readonly rewrote: boolean;
  /** Whether a tab is there that the driver has not reported, and so cannot be asked. */
  readonly hidden: boolean;
  /** How many prints have their file, this moment. */
  files(): number;
  /** From now on every new print's file is held open, until {@link BrowserPrints.leave}. */
  follow(): void;
  /** The files that came since {@link BrowserPrints.follow}, this moment; `null` for one that could not be opened in time. */
  followed(): readonly (PrintedFile | null)[];
  /** Lets go of the followed files, and removes what the browser printed and nobody reads. */
  leave(): Promise<void>;
  /**
   * The prints of the open document itself. A document that began to print
   * answers only once its print's file is there: its layout holds it up.
   * Only where the print loads images of its own does it answer before
   * (F345).
   */
  own(): Promise<readonly PrintEvent[]>;
}

/**
 * Sees every print of one browser (F262): when it began, told by its
 * document, and its file, which Firefox makes as the print begins. A page's
 * own `window.print()` is among them, a frame's and that of a tab a page
 * opened too.
 *
 * The documents tell it from the driver's own world, whose names, listeners
 * and console no page reads or replaces; each says as it begins that it
 * listens, and as it goes that it still did. A tab's own says first that a
 * page begins (F405). Only what the browser itself
 * dispatches counts. They must be listened to from the tab's first page on,
 * with no page left from before: a print nobody heard of could be taken for
 * another.
 */
export class PrintWatch implements BrowserPrints {
  private readonly told: Told[] = [];
  private unheard = false;
  /** Whether a document was found that had stopped to listen. */
  private dropped = false;
  /** The documents that said that they listen, and not yet that they go. */
  private readonly present = new Set<string>();
  /** Whether one of them was not there when all were asked last. */
  private missing = false;
  /** Whether one that was missing then may be none of the open page's, or may be there and not answer. */
  private missingOther = false;
  /** The documents that were there as the last page began, in whichever tab. */
  private older: ReadonlySet<string> = new Set();
  /** Whether a document that is none of the open page's had stopped to listen. */
  private otherDropped = false;
  /** How many messages came. */
  private messages = 0;
  /** The document around each frame's, as far as they were asked. */
  private readonly around = new Map<string, string>();
  /** The names of the prints' files, also of those that are done. */
  private readonly names = new Set<string>();
  /** The files that were there before this: of pages that are gone. */
  private readonly before: ReadonlySet<string>;
  /** The files that came while they are followed, by name. */
  private held: Map<string, PrintedFile | null> | null = null;
  private open: number[] = [];
  /** What a document's message begins with: a page cannot guess it, and one that could would only stop prints. */
  private readonly token = `kage-print-${randomBytes(12).toString('hex')} `;
  /** What a document runs as it begins, and again whenever it is asked. */
  private readonly script: (asked: boolean) => string;
  private readonly watcher: FSWatcher;
  /** Takes the script and the listener back. */
  private stop: () => void = () => undefined;
  /** Whether a tab closed that was another request's ({@link PrintWatch.strange}). */
  private strange = false;

  private constructor(
    private readonly browser: BrowserContext,
    private readonly directory: string,
    private readonly page: () => Page,
    private readonly foreign: () => boolean,
    private readonly unreported: () => boolean,
    private readonly tabWent: () => boolean,
  ) {
    this.script = (asked) => `(() => {
      const known = window.kagePrints !== undefined;
      const prints = (window.kagePrints ??= (() => {
        const id = crypto.getRandomValues(new Uint32Array(4)).join('-');
        const found = { id, list: [], key: null };
        const tell = (what) => console.log(${JSON.stringify(this.token)} + what + ' ' + id + ' ' + Date.now());
        found.keyed = (event) => {
          if (event.isTrusted && event.key === 'p') {
            found.key = event;
          }
        };
        found.print = (event) => {
          if (event.isTrusted) {
            // Its phase is 0 once nobody handles it any more. A timer would be told by its number.
            found.list.push({ at: Date.now(), inKey: found.key !== null && found.key.eventPhase !== 0 });
            tell('begin');
          }
        };
        found.printed = (event) => {
          if (event.isTrusted) {
            tell('end');
          }
        };
        // Its name is this browser's secret: no page can listen for it.
        found.called = () => {
          found.awake = true;
        };
        found.deaf = () => {
          for (let nth = 0; window.crossOriginIsolated && nth < window.length; nth += 1) {
            try {
              void window[nth].location.href;
            } catch {
              return true;
            }
          }
          return false;
        };
        found.leave = () => {
          if (found.deaf()) {
            tell('deaf');
          }
        };
        // One that dropped its listeners goes without a word.
        found.here = (event) => {
          if (event.isTrusted) {
            tell('here');
          }
        };
        found.gone = (event) => {
          if (event.isTrusted) {
            tell('gone');
          }
        };
        found.tell = tell;
        if (window.parent === window) {
          tell('page');
        }
        return found;
      })());
      prints.awake = false;
      dispatchEvent(new Event(${JSON.stringify(this.token.trim())}));
      // One that never ran this as it began was not listened to either. Only
      // the blank page a tab opens with, which nobody writes to, is none.
      const blank = window.parent === window && window.opener === null && location.href === 'about:blank';
      const dropped = !prints.awake && (known || (${String(asked)} && !blank));
      if (dropped) {
        // Told, too: the answer is lost where the document goes meanwhile.
        prints.tell('dropped');
      }
      addEventListener(${JSON.stringify(this.token.trim())}, prints.called, true);
      addEventListener('pageshow', prints.here, true);
      addEventListener('pagehide', prints.gone, true);
      addEventListener('keydown', prints.keyed, true);
      addEventListener('beforeprint', prints.print, true);
      addEventListener('afterprint', prints.printed, true);
      if (window.crossOriginIsolated) {
        // As each frame comes, and as the page goes.
        document.addEventListener('load', prints.leave, true);
        addEventListener('pagehide', prints.leave, true);
      }
      prints.tell('here');
      return { id: prints.id, deaf: prints.deaf(), list: prints.list, dropped };
    })()`;
    this.before = new Set(readdirSync(directory));
    // Told by the system, so that the file of a short print is seen too.
    this.watcher = watch(directory, (_event, name) => {
      this.note(name);
    });
    this.watcher.on('error', () => undefined);
  }

  /**
   * Listens to a browser whose only tab has loaded nothing yet, and in which
   * no other page is left that may print.
   *
   * @param directory where it prints ({@link makePrintDir}).
   * @param page the open tab.
   * @param foreign whether a tab is open whose prints may be another request's.
   * @param unreported whether a tab is open that the driver has not reported.
   * @param tabWent whether a tab that opened since is gone, also one the driver never reported.
   * @throws Error where the browser did not take it, or not in time: a tab that waits for its first document may never take note.
   */
  static async of(
    browser: BrowserContext,
    directory: string,
    page: () => Page,
    foreign: () => boolean,
    unreported: () => boolean,
    tabWent: () => boolean,
  ): Promise<PrintWatch> {
    const prints = new PrintWatch(browser, directory, page, foreign, unreported, tabWent);
    const hear = (message: { text(): string }) => {
      prints.hear(message.text());
    };
    browser.on('console', hear);
    const script = browser.addInitScript(prints.script(false));
    let takeBack = () => {
      // Not taken yet: as soon as it is.
      script.then((added) => added.dispose()).catch(() => undefined);
    };
    prints.stop = () => {
      prints.stop = () => undefined;
      browser.off('console', hear);
      takeBack();
    };
    let timer: NodeJS.Timeout | undefined;
    const late = new Promise<never>((_resolve, reject) => {
      timer = setTimeout(() => {
        reject(new Error(`no answer within ${String(TAKE_LIMIT_MS)} ms`));
      }, TAKE_LIMIT_MS);
    });
    try {
      const added = await Promise.race([script, late]);
      takeBack = () => {
        added.dispose().catch(() => undefined);
      };
      return prints;
    } catch (error) {
      prints.close();
      throw error;
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * Whether a console message is a document's word for any of these, and
   * nothing of the page: also for one the browser took too late, which is
   * gone by the time its script runs.
   */
  static tells(text: string): boolean {
    return TOLD.test(text);
  }

  private hear(text: string): void {
    if (!text.startsWith(this.token)) {
      return;
    }
    const [what, document = '', at] = text.slice(this.token.length).split(' ');
    const place = (this.messages += 1);
    if (what === 'begin') {
      this.told.push({ document, at: Number(at), begin: place, end: null, covered: false });
      return;
    }
    if (what === 'page') {
      // Of what was there until now, nothing is this page's (F405).
      this.older = new Set(this.present);
      this.otherDropped ||= this.dropped;
      return;
    }
    if (what === 'here') {
      this.present.add(document);
      return;
    }
    if (what === 'gone') {
      this.present.delete(document);
      return;
    }
    if (what === 'dropped') {
      this.dropped = true;
      this.otherDropped ||= this.older.has(document);
      return;
    }
    if (what === 'deaf') {
      this.unheard = true;
      return;
    }
    // A print within a print ends first.
    const ended = this.told.findLast((told) => told.document === document && told.end === null);
    if (ended !== undefined) {
      ended.end = place;
    }
  }

  get deaf(): boolean {
    return this.unheard;
  }

  get lapsed(): boolean {
    return this.dropped || this.missing || this.tabWent();
  }

  get rewrote(): boolean {
    return this.lapsed && !this.otherDropped && !this.missingOther && !this.tabWent();
  }

  get hidden(): boolean {
    return this.unreported();
  }

  get strangers(): boolean {
    return (this.strange ||= this.foreign());
  }

  /** A tab came that was another request's, whether it is still open or not. */
  estrange(): void {
    this.strange = true;
  }

  get heard(): readonly number[] {
    return this.told.filter((told) => !this.isCovered(told)).map((told) => told.at);
  }

  /**
   * Whether a frame was told of the print of a page around it. Firefox
   * tells the page and every frame below it that the print begins, and then
   * all of them in the same order that it is over: the frame hears both
   * after the page. A print of the frame's own that the page calls as its
   * own begins is over before the page's is.
   */
  private isCovered(told: Told): boolean {
    let page = told.covered ? undefined : this.around.get(told.document);
    while (page !== undefined) {
      const document = page;
      if (
        this.told.some(
          (other) =>
            other.document === document &&
            other.begin < told.begin &&
            other.end !== null &&
            other.end > told.begin &&
            (told.end === null || told.end > other.end),
        )
      ) {
        told.covered = true;
        break;
      }
      page = this.around.get(document);
    }
    return told.covered;
  }

  async arm(): Promise<boolean> {
    const tabs = new Set<Page>();
    const expected = [...this.present];
    const answered = new Set<string>();
    let waiting = 0;
    const armed = this.browser.pages().flatMap((page) => {
      const asked = new Map(
        page
          .frames()
          .map(
            (frame) => [frame, this.ask(frame, page).catch((): undefined => undefined)] as const,
          ),
      );
      return [...asked].map(async ([frame, listens]) => {
        const parent = frame.parentFrame();
        waiting += 1;
        const own = await listens;
        waiting -= 1;
        if (own !== undefined) {
          answered.add(own.id);
        }
        const around = parent === null ? undefined : await asked.get(parent);
        if (own !== undefined && around !== undefined) {
          this.around.set(own.id, around.id);
        }
        if (own !== undefined && parent === null) {
          tabs.add(page);
        }
      });
    });
    await endsWithin(Promise.all(armed), ARM_LIMIT_MS);
    // The word of one that just went may be under way.
    const until = performance.now() + GONE_LIMIT_MS;
    const silent = () => expected.filter((id) => this.present.has(id) && !answered.has(id));
    while (silent().length > 0 && performance.now() < until) {
      await sleep(10);
    }
    const missing = silent();
    this.missing = missing.length > 0;
    this.missingOther = this.missing && (waiting > 0 || missing.some((id) => this.older.has(id)));
    return this.browser.pages().every((page) => tabs.has(page));
  }

  /**
   * Has the tabs speak for their prints before one loads another page: a
   * document that answers is not in a print, nor is any of its process, so
   * every print it began has its file, or was told of and waits for images
   * (F345). One that does not answer may print unheard once it is gone.
   */
  async vouch(): Promise<void> {
    if (!(await this.arm())) {
      this.unheard = true;
    }
  }

  async own(): Promise<readonly PrintEvent[]> {
    const page = this.page();
    return (await this.ask(page, page)).list;
  }

  /** Has a document of that tab listen, again if it stopped. */
  private async ask(document: Page | Frame, tab: Page): Promise<Listening> {
    const listening = await document.evaluate<Listening>(this.script(true));
    this.unheard ||= listening.deaf;
    this.dropped ||= listening.dropped;
    this.otherDropped ||= listening.dropped && tab !== this.page();
    return listening;
  }

  files(): number {
    this.look();
    return this.names.size;
  }

  follow(): void {
    this.letGo();
    this.look();
    this.held = new Map();
  }

  followed(): readonly (PrintedFile | null)[] {
    this.look();
    return [...(this.held?.values() ?? [])];
  }

  async leave(): Promise<void> {
    this.letGo();
    await rm(path.join(this.directory, PRINTED_FILE), { force: true });
  }

  /**
   * Listens no more; what is told late is still known as none of the page's.
   * Not waited for: a tab opened from now on has no script, while the answer
   * comes only once every page took note, one stuck in a script never.
   */
  close(): void {
    this.end();
    this.stop();
  }

  /** Ends it: the browser closes. */
  end(): void {
    this.watcher.close();
    this.letGo();
  }

  private letGo(): void {
    this.held = null;
    for (const descriptor of this.open.splice(0)) {
      closeSync(descriptor);
    }
  }

  private look(): void {
    for (const name of readdirSync(this.directory)) {
      this.note(name);
    }
  }

  private note(name: string | null): void {
    if (name === null || !PRINT_FILE.test(name) || this.before.has(name) || this.names.has(name)) {
      return;
    }
    this.names.add(name);
    this.held?.set(name, this.hold(path.join(this.directory, name)));
  }

  private hold(file: string): PrintedFile | null {
    let descriptor: number;
    try {
      descriptor = openSync(file, 'r');
    } catch {
      return null;
    }
    this.open.push(descriptor);
    return {
      done: () => !existsSync(file),
      read: async () => {
        const data = Buffer.alloc(fstatSync(descriptor).size);
        let read = 0;
        while (read < data.length) {
          const { bytesRead } = await readAt(descriptor, data, read, data.length - read, read);
          if (bytesRead === 0) {
            break;
          }
          read += bytesRead;
        }
        return data.subarray(0, read);
      },
    };
  }
}
