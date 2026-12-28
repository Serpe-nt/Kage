import { readFileSync } from 'node:fs';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';

import {
  CONSENT_ANSWER_ALLOWANCE_MS,
  ExportStateResponseSchema,
  FlowStepEventSchema,
  MAX_PAGE_DOCUMENTS,
  MAX_URL_LENGTH,
  PageResultSchema,
  type Cookie,
  type FlowEvent,
  type FlowRequest,
  type NavigateRequest,
  type PageResult,
  type RedirectHop,
} from '@kage/contract';
import { describe, expect, it, vi } from 'vitest';
import { z } from 'zod';

import { ArtifactWriter } from './artifacts.js';
import {
  EMPTY_TAB_LABEL,
  HUMAN_BOUNDS,
  drawEmptyTabLook,
  drawHandTravel,
  motorProfile,
  tempo,
  type InputDevice,
} from './behavior/index.js';
import { consentBoxExpression, consentLookExpression, consentShownExpression } from './consent.js';
import { ConsoleLog } from './console-log.js';
import type { BrowserCookie } from './cookies.js';
import {
  EngineError,
  PrintUnavailable,
  ScreenshotUnavailable,
  silentLog,
  type OperationEnv,
} from './engine.js';
import { CAPTURE_RESERVE_MS } from './flow/executor.js';
import { INPUT_LOST, type InputSeen } from './flow/input-reached.js';
import { SeededRandom } from './seeded-random.js';
import {
  NAVIGATION_IMAGES_MS,
  PageMoved,
  PageSession,
  READ_ADDRESS,
  READ_DOCUMENT_URI,
  READ_FIRST_PAINT,
  readPainted,
  readShows,
  READ_LIMIT_MS,
  READ_SHOWN,
  entriesToGoBack,
  errorPageTarget,
  isBrowserErrorPage,
  nameable,
  plainAddress,
  type DriverPage,
  type DriverRequest,
  type DriverResponse,
  type DriverTab,
  type GivenUp,
  type SessionDriver,
  type TabHistory,
} from './session.js';

const site = (path: string) => `https://www.example.org${path}`;
const plain = (path: string) => plainAddress(site(path)) ?? '';

/** What a page says of its tab: by default one that began with the open page. */
const tab = (change: Partial<TabHistory> = {}): TabHistory => {
  const before = change.before ?? [];
  return { api: true, before, listed: before.length + 1, total: before.length + 1, ...change };
};

describe('the address a link is compared by', () => {
  it('is the origin, the path without the slash it ends on, and the query', () => {
    expect(plainAddress('https://www.example.org/a/b?x=1&y=2#part')).toBe(
      'https://www.example.org/a/b?x=1&y=2',
    );
    expect(plainAddress('https://www.example.org/a/b/')).toBe('https://www.example.org/a/b');
    expect(plainAddress('https://www.example.org/')).toBe('https://www.example.org');
    expect(plainAddress('HTTPS://WWW.Example.org:443/a')).toBe('https://www.example.org/a');
    expect(plainAddress('http://localhost:8088/site/?page=2')).toBe(
      'http://localhost:8088/site?page=2',
    );
    // Two addresses of one page compare equal, two pages do not.
    expect(plain('/site/')).toBe(plain('/site#team'));
    expect(plain('/site?page=2')).not.toBe(plain('/site'));
    expect(plainAddress('https://blog.example.org/a')).not.toBe(plain('/a'));
  });

  it('is nothing for what is no address', () => {
    expect(plainAddress('not an address')).toBeNull();
    expect(plainAddress('')).toBeNull();
    expect(plainAddress(null)).toBeNull();
    expect(plainAddress(undefined)).toBeNull();
  });
});

describe('how far back in its tab a persona goes for a page', () => {
  const wanted = plain('/listing');

  it('goes as far as the browser names the page, nearest first', () => {
    expect(entriesToGoBack(tab({ before: [site('/listing')] }), wanted, 3, true)).toBe(1);
    expect(entriesToGoBack(tab({ before: [site('/listing'), site('/a')] }), wanted, 3, true)).toBe(
      2,
    );
    expect(
      entriesToGoBack(
        tab({ before: [site('/listing'), site('/a'), site('/listing'), site('/b')] }),
        wanted,
        10,
        true,
      ),
    ).toBe(2);
    // The address as the tab has it: with a fragment, with a slash at its end.
    expect(entriesToGoBack(tab({ before: [site('/listing/#top')] }), wanted, 1, true)).toBe(1);
    // The browser's word is enough: what the session saw does not matter.
    expect(entriesToGoBack(tab({ before: [site('/listing')] }), wanted, 3, false)).toBe(1);
  });

  it('does not move when the browser names every entry within reach and none is the page', () => {
    // Not in the tab at all.
    expect(entriesToGoBack(tab({ before: [site('/a'), site('/b')] }), wanted, 3, true)).toBe(0);
    expect(entriesToGoBack(tab(), wanted, 3, true)).toBe(0);
    // In the tab, and further back than the persona may go.
    const far = tab({ before: [site('/listing'), site('/a'), site('/b')] });
    expect(entriesToGoBack(far, wanted, 2, true)).toBe(0);
    expect(entriesToGoBack(far, wanted, 3, true)).toBe(3);
    // Entries nobody names lie behind the ones within reach: out of reach too.
    expect(
      entriesToGoBack(
        tab({ before: [site('/a'), site('/b'), site('/c')], listed: 4, total: 6 }),
        wanted,
        3,
        true,
      ),
    ).toBe(0);
    // Nobody may go back at all.
    expect(entriesToGoBack(tab({ before: [site('/listing')] }), wanted, 0, true)).toBe(0);
  });

  it('goes and looks where an entry has no name, and only for a page the tab has shown', () => {
    // An entry whose address the browser keeps back.
    const kept = tab({ before: [null, site('/a')] });
    expect(entriesToGoBack(kept, wanted, 3, true)).toBe(2);
    expect(entriesToGoBack(kept, wanted, 3, false)).toBe(0);
    // Within a reach of one the browser names the entry, and it is another page.
    expect(entriesToGoBack(kept, wanted, 1, true)).toBe(0);
    expect(entriesToGoBack(tab({ before: [site('/a'), null] }), wanted, 1, true)).toBe(1);
    // A name behind one that is kept back: as far as the name, the other is looked at on the way.
    expect(entriesToGoBack(tab({ before: [site('/listing'), null] }), wanted, 3, false)).toBe(2);
    // Entries of another origin are not listed at all: the tab has more than the browser names.
    const foreign = tab({ before: [], listed: 1, total: 3 });
    expect(entriesToGoBack(foreign, wanted, 3, true)).toBe(2);
    expect(entriesToGoBack(foreign, wanted, 1, true)).toBe(1);
    expect(entriesToGoBack(foreign, wanted, 3, false)).toBe(0);
    // Past the ones it names, as far as the reach goes.
    expect(
      entriesToGoBack(tab({ before: [site('/a')], listed: 2, total: 4 }), wanted, 3, true),
    ).toBe(3);
    expect(
      entriesToGoBack(tab({ before: [site('/a')], listed: 2, total: 3 }), wanted, 3, true),
    ).toBe(2);
  });

  it('goes entry by entry in a browser that lists nothing, when there is anything to go back to', () => {
    const blind = (total: number): TabHistory => ({ api: false, before: [], listed: 0, total });
    expect(entriesToGoBack(blind(4), wanted, 3, true)).toBe(3);
    expect(entriesToGoBack(blind(2), wanted, 1, true)).toBe(1);
    // The tab began with the open page, or never showed the one wanted.
    expect(entriesToGoBack(blind(1), wanted, 3, true)).toBe(0);
    expect(entriesToGoBack(blind(4), wanted, 3, false)).toBe(0);
    expect(entriesToGoBack(blind(4), wanted, 0, true)).toBe(0);
  });
});

const PERSONA_SEED = '0b6d1f4e8a2c5397b1d3f5a7c9e0b2d4f6a8c0e2b4d6f8a1c3e5a7c9e1b3d5f7';
const REQUEST_SEED = '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac';

/** The text of the page a scripted browser shows in place of one it could not load. */
const BROWSERS_OWN = '<html><body>the browser’s own page</body></html>';

/** What a scripted browser was asked to do, for assertions. */
interface Driven {
  /** The addresses the driver was asked to load, in order. */
  readonly loaded: string[];
  /** Every input of any kind: through the display's devices or through the driver. */
  readonly input: string[];
  /** How often the display's input device was opened. */
  opened: number;
}

/** The tabs of a scripted browser besides the one it began with (F96). */
interface Tabs {
  /** How often a fresh tab replaced the open one. */
  fresh: number;
  /** The tabs a page opened (F184), closed ones too. */
  readonly opened: { readonly url: string; closed: boolean; readonly tab: DriverTab }[];
  /** How often the open tab was put in front again. */
  fronts: number;
  /** Whether the open tab has the focus: not while a tab a page opened is in front of it. */
  focused: boolean;
  /** Whether putting the open tab in front gives it the focus back; a browser that refuses keeps the other in front. */
  frontable: boolean;
  /** Has a page open a tab: the browser shows it in front, and reports it. */
  open(url: string): void;
  /** Whether a read waits for the document the tab waits for, as Chrome's does; Firefox's does not. */
  readsWait: boolean;
  /** Whether the driver tells nothing of an app’s link, as Firefox’s does not (F290). */
  untold: boolean;
  /** What the page says of the input it was given (F413); the driver presses keys once there is one. */
  seen: (() => InputSeen) | null;
  /** Whether the page has no element at all: the driver's wait for one runs out its time (F273). */
  bare: boolean;
  /** How long an element the driver waits for takes to appear, in ms. */
  appears: number;
  /** How often a page was asked anything: an expression, its title or its content. */
  evaluated: number;
  /**
   * Has the request the tab waits for fail, the browser showing its own
   * error page in place of the page before (`waits=`; the second review
   * of #112).
   */
  breakOff: () => void;
  /**
   * Has the page send the tab to an address that does not answer: Chrome
   * answers no read from then on, Firefox's page before does. With `fails` the request fails at once
   * and the browser shows its own error page (the third review of #112);
   * with `stays` too it fails and the tab keeps its page, as one whose
   * answer the browser did not show does.
   */
  sendOn: (to: string, fails?: boolean, stays?: boolean) => void;
  /** Has a frame of the page go to an address that the browser shows nothing for (F474). */
  frameFails: (to: string) => void;
  /** Has the page go to an address that answers at once (the fourth review of #112). */
  goes: (to: string, shownAs?: string, status?: number) => void;
  /** Has the page answer no read again. */
  hang: () => void;
  /** Has the page go to an address that is answered, its document still to come (F261). */
  stalls: (url: string, status?: number) => DriverRequest;
  /**
   * Has the page send the tab to an address that answers `403` with an
   * empty body: Firefox shows its own page under that address (F189, F273).
   */
  refuses: (url: string) => void;
  /**
   * The same in the order Firefox tells it: answered at once, by way of a
   * redirect at `via` where one is given; `ends` ms later the driver says
   * that the request finished, or, with a `failure`, that it failed so; and
   * Firefox shows its own page after `shows` ms. Until then the page before
   * is there and answers (F726).
   */
  replaces: (
    url: string,
    failure: string | null,
    ends: number,
    shows: number,
    via?: string,
  ) => void;
  /** Has the browser show its own page for `url` at once, whatever the driver told of it (F726). */
  fallsTo: (url: string) => void;
  /**
   * Has the page send the tab to `url`, answered with a redirect to `to`
   * that Firefox does not follow (F300): `failure` is the name it gives,
   * `null` where it says nothing more. Its error page comes `shows` ms
   * later; `null` where it keeps the page. The driver says that it failed
   * `after` ms late.
   */
  bounces: (
    url: string,
    to: string,
    failure: string | null,
    shows: number | null,
    after?: number,
  ) => void;
  /** Until when the page answers no look at its document's address (F300). */
  mute: number;
  /** Has the page send the tab where nothing answers; the error page comes `shows` ms after it failed. */
  drops: (url: string, failure: string, shows: number) => void;
  /** Reports an answer of another navigation of the tab, which goes on waiting (the fourth review of #112). */
  /** With `status` as that one: a `204` leaves the tab where it is. */
  answers: (url: string, status?: number) => void;
  /** Has the page ask for data; what is returned reports the answer. */
  asks: (url: string) => () => void;
  /** Has the page fetch data whose body takes `ms` to read (the second review of #116). */
  fetches: (url: string, ms: number) => void;
  /**
   * Has the browser bring a page back out of its back/forward cache, as a
   * script's `history.back()` does: no request, and the page fetches and
   * logs as it is shown (the review of #119).
   */
  brings: (url: string) => void;
  /** Has a request the tab waits for answered, and its page shown: Firefox's own for an error with no content (F734). */
  comes: (asked: DriverRequest, status?: number, empty?: boolean) => void;
  /** When the document the page shows began (F734). */
  born: number;
  /** Has the page write another address into the bar (`history.pushState`): no request and no other document. */
  writes: (url: string) => void;
  /** What happens while the document's text is read, once. */
  whileRead: (() => void) | null;
  /** What happens while the page is asked which document it is, once. */
  whileAsked: (() => void) | null;
  /**
   * What the driver does as it is asked to go back, once: `went` has the tab
   * show the page before. `true` where it gives up though the browser goes
   * back, as at a load the way back broke off (F351).
   */
  onBack: ((went: () => void) => boolean) | null;
  /** The last redirect of a load that is over, as Chrome's debugger saw it (F351). */
  gaveUpAt: GivenUp | null;
  /** An answer of a document's request, which a redirect at `from` led to. */
  answer: (url: string, status?: number, to?: string, from?: DriverRequest) => DriverResponse;
  /** Reports an event of the open tab as the driver does. */
  reports: (event: string, value: unknown) => void;
  /** Every stop of what the open tab loads, and whether it was of a load that failed (F261). */
  readonly stops: boolean[];
  /** Whether the browser ended, as its driver tells (F336). */
  ended: boolean;
  /** What the browser does when it is told to stop; answers at once unless a test says. */
  stop: () => Promise<void>;
  /** What the browser names a document's request that failed by; `null` for no name. */
  failure: string | null;
  /** Every read of a page: the tab it was asked of (`0` the first, `1` the first fresh one), and what (F252). */
  readonly reads: { readonly tab: number; readonly what: string }[];
}

/** Waits `ms` milliseconds. */
const sleep = (ms: number) =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, ms);
  });

/**
 * A browser that answers every navigation with one small page, at once:
 * enough of a driver for the session to load, wait, dwell and capture. A
 * navigation to an address with `fail` in it fails as the network would.
 * One with `redirect=<address>` is answered with a redirect there, which
 * the browser cannot load; one with `moves=<address>` loads, and its
 * script then sends the tab there, which the browser cannot load either:
 * both end on the browser's own error page, as Chrome does (F102). One
 * with `ffmoves=<address>` loads and moves there as Firefox does: the tab
 * keeps that address and its document is Firefox's error page (F167). One
 * with `refused=<address>` is answered with a redirect there that the
 * browser refuses to follow and tells only its debugger of, as Chrome does
 * for `file:` (F167). One with `ffrefused` in it is answered with an
 * empty `403` that Firefox replaces with its own error page, and never
 * loads (F189). One
 * with `stuck` in it loads, and then answers no read again (its script
 * never yields); one with `crash` loads, and then its renderer crashes
 * (F103). One with `refreshes=<address>` loads, and its meta refresh
 * sends the tab there while the hand reads where the page is: the read
 * fails as Firefox's does (F192). One with `readbreaks=<message>` loads,
 * and the hand's look at where the page is fails with that message. One
 * with `ffsends=<address>` is answered, and its script sends the tab there
 * before its `load`, where nothing answers: Firefox shows its own page
 * under that address and the load never ends (F200). One with
 * `later=<address>` loads, and 150 ms later moves itself there, where a
 * page with another title loads (F201). One with `revalidated` in it is
 * answered `304`, and the driver names the kept page's head (F178); one
 * with `chrome403` in it gets an empty `403` Chrome replaces with its own
 * page, which only the driver's debugger saw (F204). One with
 * `waits=<address>` loads, and its script then sends the tab there: until
 * that document comes the page answers no read, as Chrome's does, and it
 * comes after `answers=<ms>`, or never; with `breaks=<ms>` the request
 * fails after that long instead, with `finishes=<ms>` it finishes with no
 * response reported; with `reads` the page answers its reads meanwhile, as
 * Firefox's does (QA round four, flow-01). With `asks=<ms>` the tab is sent
 * there only that much later; with `hops=<n>&every=<ms>` the address
 * redirects to itself every `every` ms, each hop reported finished before
 * the next is asked, as patchright reports it; with `relabels=<ms>` the page
 * changes its own address then, with `downloads=<ms>` a download of another
 * address begins then, with `commits=onheaders` the document comes as the
 * head of the page before is looked at (review of #112). With
 * `nofollow=<status>` the address answers at once with that redirect's
 * status and a page Chrome shows, as it has nowhere to go: a `302`'s
 * `Location` is empty, another's names an address (the third review of
 * #112). One with
 * `unanswered` in it is asked for and runs out of its time, the tab going
 * on waiting for it (F261), with `challenged` in it once its proxy asked
 * for the credentials and it was asked for again, as Firefox does; one with `askslate=<ms>` is asked for only after that long;
 * one with `brokenoff` in it is asked for and broken off with no answer, the tab
 * still on the page before, as Chrome breaks off a `304` it kept no page
 * for; with `stuck` in it too, the page before answers no read from then on.
 * One with `stays=<what>` leaves the tab on the page before, which fetches,
 * logs a line and asks for a challenge vendor's script before and after the
 * answer: a `204`, a `file` the browser saves, a `body` that does not come
 * after its head or is `broken` off, one that `stalls`, whose
 * protocol Firefox's driver tells only once the whole is there (with
 * `wholeafter=<ms>` it is then, and shown after that), a redirect (`hop`) whose
 * target never answers, or `never`; `came` is a page that did come, gave
 * itself another address and loaded no further; with `stuck` in it too, the
 * tab answers no read from then on. One with `logs=<line>` logs it once it
 * loaded, and `asksin` has the page before ask for data that comes after
 * the answer. With `lateload` in it the page before ends its load first.
 * With `downloading=<what>` a download begins while the page still loads:
 * of a `frame`'s, or of a file the page itself sends the tab to, straight
 * (`self`, or `cut` where the driver breaks the load off at it too), by a
 * redirect (`via`), once it had loaded (`after`), or named once only and
 * before the answer is (`early`), or from the page's `own` address, named
 * before the answer too (`own-early`). Its load
 * then ends `never` or in a `crash` with `ends=`, its network's use `late`. With `onward=<address>` the
 * page sends the tab there before its load, and that page to a file. With
 * `answersin=<address>` the page's own navigation there is answered 100 ms
 * later, and the tab still shows the page, as Camoufox reports it.
 * Each tab keeps a history as Chrome keeps it: the blank page it began
 * with stays an entry, every navigation adds one, and the browser's own way
 * back moves to the entry before without asking anyone for it.
 */
function scriptedDriver(): { driver: SessionDriver; driven: Driven; tabs: Tabs } {
  const driven: Driven = { loaded: [], input: [], opened: 0 };
  // When the whole of an answer that stalls is there (F261).
  const wholes = new WeakMap<DriverResponse, Promise<void>>();
  let reportTab: (pending?: boolean, tab?: DriverTab) => void = () => undefined;
  const tabs: Tabs = {
    fresh: 0,
    opened: [],
    fronts: 0,
    focused: true,
    frontable: true,
    readsWait: true,
    untold: false,
    bare: false,
    appears: 0,
    evaluated: 0,
    breakOff: () => undefined,
    sendOn: () => undefined,
    frameFails: () => undefined,
    seen: null,
    goes: () => undefined,
    hang: () => undefined,
    stalls: (url) => {
      throw new Error(`no tab to go to ${url}`);
    },
    answers: () => undefined,
    refuses: () => undefined,
    replaces: () => undefined,
    fallsTo: () => undefined,
    bounces: () => undefined,
    mute: 0,
    drops: () => undefined,
    asks: () => () => undefined,
    fetches: () => undefined,
    brings: () => undefined,
    comes: () => undefined,
    born: 1,
    writes: () => undefined,
    whileRead: null,
    whileAsked: null,
    onBack: null,
    gaveUpAt: null,
    answer: () => {
      throw new Error('no page is open');
    },
    reports: () => undefined,
    stops: [],
    ended: false,
    stop: () => Promise.resolve(),
    failure: null,
    reads: [],
    open: (url) => {
      const entry = {
        url,
        closed: false,
        tab: { url: () => url },
      };
      tabs.opened.push(entry);
      tabs.focused = false;
      reportTab(false, entry.tab);
    },
  };
  // What only the browser's debugger saw of the latest navigation (F167).
  let unanswered: RedirectHop[] = [];
  const consoleLog = new ConsoleLog();
  // What happens while the session lets the browser settle after a failed
  // load, once (the review of #106).
  let onSettle: (() => void) | null = null;
  const refuse = (what: string) => () => {
    driven.input.push(what);
    return Promise.reject(new Error(`no ${what} in this test`));
  };
  let pages = 0;
  const makePage = (): DriverPage => {
    const number = pages;
    pages += 1;
    // Each event has listeners of its own type; the page hands each the value of its event.
    const listeners = new Map<string, ((value: never) => void)[]>();
    const emit = (event: string, value?: unknown) => {
      for (const listener of listeners.get(event) ?? []) {
        listener(value as never);
      }
    };
    let address = 'about:blank';
    // The tab shows another address, as the drivers report it: after the answer.
    const moved = () => {
      emit('framenavigated', mainFrame);
    };
    // The document's own address where it is not the tab's (Firefox's error page).
    let documentUri: string | null = null;
    const history = ['about:blank'];
    // A page whose script never yields answers no read again.
    let stuck = false;
    // The page's meta refresh, and a look of the hand's that fails (F192).
    let refreshTo: string | null = null;
    let readFailure: string | null = null;
    // The title of the document the tab shows.
    let title = 'A page';
    const never = new Promise<never>(() => undefined);
    // The document the tab waits for, while it waits: no read is answered before it comes.
    let committing: Promise<void> | null = null;
    // How long the next look at the document's address takes (F252).
    let holdFor = 0;
    const reading = <T>(value: T): Promise<T> =>
      stuck ? never : committing !== null ? committing.then(() => value) : Promise.resolve(value);
    const mainFrame = { url: () => address };
    // What the page's own load waits for.
    let loads: Promise<void> = Promise.resolve();
    let complete = true;
    tabs.sendOn = (to, fails = false, stays = false) => {
      const asked = answer(to).request();
      emit('request', asked);
      if (fails) {
        emit('requestfailed', asked);
        committing = null;
        if (!stays) {
          address = 'chrome-error://chromewebdata/';
        }
      } else {
        // Firefox's page before answers its reads meanwhile (F235).
        committing = tabs.readsWait ? never : null;
      }
    };
    tabs.frameFails = (to) => {
      const asked = { ...answer(to).request(), frame: () => ({ url: () => site('/frame') }) };
      emit('request', asked);
      emit('requestfailed', asked);
    };
    tabs.hang = () => {
      stuck = true;
    };
    tabs.goes = (to, shownAs = to, status = 200) => {
      const there = answer(to, status);
      emit('request', there.request());
      committing = null;
      address = shownAs;
      emit('response', there);
      moved();
    };
    tabs.answers = (url, status = 200) => {
      emit('response', answer(url, status));
    };
    tabs.refuses = (url) => {
      const refusal = answer(url, 403);
      emit('request', refusal.request());
      emit('response', refusal);
      address = url;
      history.push(url);
      documentUri = `about:neterror?e=httpErrorPage&u=${encodeURIComponent(url)}&c=UTF-8`;
      moved();
    };
    const showsLater = (url: string, ms: number) => {
      setTimeout(() => {
        address = url;
        documentUri = `about:neterror?e=netReset&u=${encodeURIComponent(url)}&c=UTF-8`;
        moved();
      }, ms);
    };
    tabs.replaces = (url, failure, ends, shows, via) => {
      const hop = via === undefined ? null : answer(via, 302, url);
      if (hop !== null) {
        emit('request', hop.request());
        emit('response', hop);
        emit('requestfinished', hop.request());
      }
      const refusal = answer(url, 403, undefined, hop?.request() ?? null);
      emit('request', refusal.request());
      emit('response', refusal);
      tabs.failure = failure;
      const end = () => {
        emit(failure === null ? 'requestfinished' : 'requestfailed', refusal.request());
      };
      if (ends === 0) {
        end();
      } else {
        setTimeout(end, ends);
      }
      showsLater(url, shows);
    };
    tabs.fallsTo = (url) => {
      if (tabs.readsWait) {
        address = 'chrome-error://chromewebdata/';
      } else {
        address = url;
        documentUri = `about:neterror?e=netReset&u=${encodeURIComponent(url)}&c=UTF-8`;
      }
      moved();
    };
    tabs.bounces = (url, to, failure, shows, after = 0) => {
      const hop = answer(url, 302, to);
      emit('request', hop.request());
      emit('response', hop);
      if (failure !== null) {
        tabs.failure = failure;
        if (after === 0) {
          emit('requestfailed', hop.request());
        } else {
          setTimeout(() => {
            emit('requestfailed', hop.request());
          }, after);
        }
      }
      if (shows !== null) {
        showsLater(url, shows);
      }
    };
    tabs.drops = (url, failure, shows) => {
      const asked = answer(url).request();
      emit('request', asked);
      tabs.failure = failure;
      emit('requestfailed', asked);
      showsLater(url, shows);
    };
    tabs.stalls = (url, status = 200) => {
      const there = answer(url, status);
      emit('request', there.request());
      emit('response', there);
      return there.request();
    };
    tabs.asks = (url) => {
      const there = fetched(url);
      emit('request', there.request());
      return () => {
        emit('response', there);
        emit('requestfinished', there.request());
      };
    };
    tabs.reports = emit;
    tabs.answer = (url, status, to, from) => answer(url, status, to, from);
    tabs.brings = (url) => {
      address = url;
      moved();
      tabs.asks(`${url}/shown`)();
      consoleLog.add({ level: 'info', source: 'console-api', text: `shown ${url}`, url });
    };
    tabs.comes = (asked, status = 200, empty = false) => {
      const url = asked.url();
      emit('response', { ...answer(url, status), request: () => asked });
      if (empty) {
        // Firefox calls that a failure, and then shows its own page.
        tabs.failure = 'NS_ERROR_NET_EMPTY_RESPONSE';
        emit('requestfailed', asked);
      } else {
        emit('requestfinished', asked);
      }
      address = url;
      tabs.born += 1;
      if (empty) {
        documentUri = `about:neterror?e=httpErrorPage&u=${encodeURIComponent(url)}&c=UTF-8`;
        // Firefox never calls its own page complete.
        complete = false;
      }
      moved();
    };
    tabs.writes = (url) => {
      written = { from: address, to: url };
      address = url;
      moved();
    };
    tabs.fetches = (url, ms) => {
      emit('response', fetched(url, { ms, first: () => undefined }));
    };
    // What a look at an answer's head sets off, once (review of #112).
    let onHeaders: (() => void) | null = null;
    const answer = (
      url: string,
      status = 200,
      location?: string,
      from: DriverRequest | null = null,
    ): DriverResponse => {
      const request: DriverRequest = {
        url: () => url,
        method: () => 'GET',
        resourceType: () => 'document',
        isNavigationRequest: () => true,
        frame: () => mainFrame,
        headers: () => ({}),
        redirectedFrom: () => from,
        response: () => Promise.resolve(response),
        failure: () => (tabs.failure === null ? null : { errorText: tabs.failure }),
      };
      const response: DriverResponse = {
        url: () => url,
        status: () => status,
        headers: () => ({
          'content-type': 'text/html',
          ...(location === undefined ? {} : { location }),
          ...(url.includes('says-length') ? { 'content-length': '4' } : {}),
          ...(url.includes('attached') ? { 'content-disposition': 'attachment' } : {}),
        }),
        headersArray: () => {
          const then = onHeaders;
          onHeaders = null;
          then?.();
          return Promise.resolve([{ name: 'content-type', value: 'text/html' }]);
        },
        body: () => Promise.resolve(Buffer.from('<p>A page</p>')),
        request: () => request,
      };
      return response;
    };
    // What the page's own script fetched: data, answered at once; its body
    // read after `later` ms when given, and `first` done right before.
    const fetched = (url: string, later?: { ms: number; first: () => void }): DriverResponse => {
      const request: DriverRequest = {
        url: () => url,
        method: () => 'GET',
        resourceType: () => 'fetch',
        isNavigationRequest: () => false,
        frame: () => mainFrame,
        headers: () => ({}),
        redirectedFrom: () => null,
        response: () => Promise.resolve(response),
        failure: () => null,
      };
      const body = Buffer.from('{"polled":true}');
      const response: DriverResponse = {
        url: () => url,
        status: () => 200,
        headers: () => ({ 'content-type': 'application/json' }),
        headersArray: () => Promise.resolve([{ name: 'content-type', value: 'application/json' }]),
        body: () =>
          later === undefined
            ? Promise.resolve(body)
            : new Promise((resolve) =>
                setTimeout(() => {
                  later.first();
                  resolve(body);
                }, later.ms),
              ),
        request: () => request,
      };
      return response;
    };
    // A navigation of the page's own whose answer arrives at the next look
    // at the document's URI (the review of #106).
    let movesOnLook: string | null = null;
    // The address a page with another now was loaded from.
    let cameFrom: string | null = null;
    // The address before a script wrote another one, and the one it wrote.
    let written: { from: string; to: string } | null = null;
    const page: DriverPage = {
      url: () => address,
      title: () => {
        tabs.evaluated += 1;
        tabs.reads.push({ tab: number, what: 'title' });
        return reading(title);
      },
      content: () => {
        tabs.evaluated += 1;
        tabs.reads.push({ tab: number, what: 'content' });
        const happens = tabs.whileRead;
        tabs.whileRead = null;
        happens?.();
        return reading(
          isBrowserErrorPage(documentUri ?? address)
            ? BROWSERS_OWN
            : '<html><body><p>A page</p></body></html>',
        );
      },
      mainFrame: () => mainFrame,
      frames: () => [mainFrame],
      goto: async (url, options) => {
        const askedLate = new URL(url, 'http://a.test/').searchParams.get('askslate');
        if (askedLate !== null) {
          await sleep(Number(askedLate));
        }
        driven.loaded.push(url);
        // The document the tab showed: a load the browser breaks off leaves it.
        const shownUri = documentUri;
        documentUri = null;
        committing = null;
        unanswered = [];
        title = 'A page';
        if (url.includes('chrome403')) {
          // Chrome: its own page in place of the answer, which its driver never names.
          emit('request', answer(url).request());
          address = 'chrome-error://chromewebdata/';
          return Promise.reject(new Error('net::ERR_HTTP_RESPONSE_CODE_FAILURE'));
        }
        if (url.includes('fail')) {
          return Promise.reject(new Error('net::ERR_NAME_NOT_RESOLVED'));
        }
        if (url.includes('brokenoff')) {
          emit('request', answer(url).request());
          stuck = url.includes('stuck');
          return Promise.reject(new Error('net::ERR_ABORTED'));
        }
        if (url.includes('asked-again')) {
          // Firefox over plain http: its proxy wants the credentials, and
          // the request sent with them ends by the name in `ends`.
          const challenge = answer(url, 407);
          emit('request', challenge.request());
          emit('response', challenge);
          emit('requestfinished', challenge.request());
          const again = answer(url).request();
          emit('request', again);
          tabs.failure = new URL(url).searchParams.get('ends');
          emit('requestfailed', again);
          return Promise.reject(new Error(`page.goto: ${String(tabs.failure)}`));
        }
        if (url.includes('unanswered')) {
          // The site never answers: the load runs out of its time, and the
          // tab goes on waiting (F261).
          const challenge = answer(url, 407);
          emit('request', challenge.request());
          if (url.includes('challenged')) {
            emit('response', challenge);
            emit('requestfinished', challenge.request());
            emit('request', answer(url).request());
          }
          return sleep(options.timeout).then(() => {
            throw new Error(`Timeout ${String(options.timeout)}ms exceeded.`);
          });
        }
        if (url.includes('upgraded-file')) {
          // Firefox goes to `https` by itself (a `307` of its own), saves
          // what answers there, and ends the load well.
          const to = `${url}&https`;
          const hop = answer(url, 307, to);
          emit('request', hop.request());
          emit('response', hop);
          emit('request', answer(to, 200, undefined, hop.request()).request());
          emit('download', { url: () => to });
          return Promise.resolve(hop);
        }
        if (url.includes('saves-file')) {
          // Chrome over plain http: the answer is a file it holds for the
          // person, the driver says a download began, and the load never
          // ends (F120).
          emit('request', answer(url).request());
          setTimeout(() => {
            emit('download', { url: () => url });
          }, 50);
          return never;
        }
        if (url.includes('ffrefused')) {
          // Firefox: the answer is seen, its own page shown, no `load`.
          const refusal = answer(url, 403);
          emit('request', refusal.request());
          address = url;
          history.push(url);
          emit('response', refusal);
          documentUri = `about:neterror?e=httpErrorPage&u=${encodeURIComponent(url)}&c=UTF-8`;
          // Its driver ends the load by the name it has for the request's
          // failure, where it calls the request failed.
          const ends = new URL(url).searchParams.get('ends');
          if (ends !== null) {
            tabs.failure = ends;
            emit('requestfailed', refusal.request());
            return Promise.reject(new Error(`page.goto: ${ends}`));
          }
          return new Promise((_, reject) =>
            setTimeout(
              () => {
                reject(new Error('Timeout exceeded'));
              },
              Math.min(options.timeout, 3000),
            ),
          );
        }
        const sent = (key: string) => new URL(url).searchParams.get(key);
        if (url.includes('nocontent')) {
          // The site answers with no page: the tab stays on the page before,
          // which goes on fetching and logging, and the browser breaks the
          // load off. With `thenmoves=<address>` the page before's own
          // navigation is answered at the next look at the document's URI,
          // with `latemoves=<address>` while its last fetch's body is read
          // (the review of #106).
          const empty = answer(url, 204);
          emit('request', empty.request());
          emit('response', empty);
          const late = sent('latemoves');
          emit(
            'response',
            fetched(
              site('/api/polled'),
              late === null
                ? undefined
                : {
                    ms: 300,
                    first: () => {
                      const moved = answer(late);
                      emit('request', moved.request());
                      emit('response', moved);
                    },
                  },
            ),
          );
          consoleLog.add({ level: 'info', source: 'console-api', text: 'polled', url: address });
          movesOnLook = sent('thenmoves');
          documentUri = shownUri;
          // With `sendson=<address>` the page before sends the tab on
          // before the browser breaks the load off (the third review of #112).
          const sendsOn = sent('sendson');
          if (sendsOn !== null) {
            tabs.sendOn(sendsOn);
          }
          // With `settleanswers=<address>` a navigation of the page before
          // is answered while the browser settles.
          const settles = sent('settleanswers');
          if (settles !== null) {
            onSettle = () => {
              const moved = answer(settles);
              emit('request', moved.request());
              emit('response', moved);
            };
          }
          return Promise.reject(new Error('page.goto: net::ERR_ABORTED'));
        }
        if (url.includes('lateload')) {
          emit('domcontentloaded');
          emit('load');
        }
        const stays = sent('stays');
        if (stays !== null) {
          stuck = url.includes('stuck');
          const polled = () => {
            tabs.asks(site('/api/polled'))();
            const script = answer(site('/cdn-cgi/challenge-platform/polled.js')).request();
            emit('request', {
              ...script,
              resourceType: () => 'script',
              isNavigationRequest: () => false,
            });
            consoleLog.add({ level: 'info', source: 'console-api', text: 'polled', url: address });
          };
          const there =
            stays === 'hop'
              ? answer(url, 302, site('/silent'))
              : answer(url, stays === '204' ? 204 : 200);
          let whole: () => void = () => undefined;
          if (stays === 'stalls') {
            const ended = new Promise<void>((resolve) => {
              whole = resolve;
            });
            wholes.set(there, ended);
            const body = there.body.bind(there);
            Object.assign(there, { body: () => ended.then(body) });
          }
          emit('request', there.request());
          polled();
          if (stays !== 'never') {
            emit('response', there);
          }
          const wholeAfter = sent('wholeafter');
          if (wholeAfter !== null) {
            setTimeout(() => {
              emit('requestfinished', there.request());
              whole();
              setTimeout(() => {
                address = url;
                moved();
              }, 30);
            }, Number(wholeAfter));
          }
          if (stays === 'came') {
            address = url;
            cameFrom = url;
            moved();
            address = site('/moved');
            moved();
          }
          if (stays === 'hop') {
            emit('request', answer(site('/silent'), 200, undefined, there.request()).request());
          }
          polled();
          return Promise.reject(
            new Error(
              stays === '204'
                ? 'page.goto: net::ERR_ABORTED'
                : stays === 'file'
                  ? 'page.goto: Download is starting'
                  : stays === 'broken'
                    ? 'page.goto: <unknown error>'
                    : 'page.goto: Timeout 100ms exceeded.',
            ),
          );
        }
        const toUnkept = sent('tounkept');
        if (toUnkept !== null) {
          // Chrome: a redirect to a `304` it kept no page for; the driver
          // names the redirect, only the debugger heard the `304`.
          const moved = answer(url, 302, toUnkept);
          emit('request', moved.request());
          emit('response', moved);
          emit('request', answer(toUnkept).request());
          return Promise.reject(new Error('page.goto: net::ERR_ABORTED'));
        }
        if (url.includes('unkept')) {
          // Chrome: a `304` it kept no page for, which its driver names no
          // response for, only its debugger heard. With
          // `thenrefused=<address>` the page before is then sent on by a
          // redirect there, which the browser refuses (review of #106).
          emit('request', answer(url).request());
          const refusedLater = sent('thenrefused');
          if (refusedLater !== null) {
            setTimeout(() => {
              unanswered = [{ url: site('/moving'), status: 302, location: refusedLater }];
            }, 50);
          }
          return Promise.reject(new Error('page.goto: net::ERR_ABORTED'));
        }
        const strayVia = sent('strayvia');
        if (strayVia !== null) {
          // A redirect, and the page the tab still shows fetches before the
          // page it leads to answers.
          const moved = answer(url, 302, strayVia);
          emit('request', moved.request());
          emit('response', moved);
          emit('response', fetched(site('/api/stray?via')));
          const there = answer(strayVia, 200, undefined, moved.request());
          emit('request', there.request());
          address = strayVia;
          history.push(strayVia);
          emit('response', there);
          emit('framenavigated', mainFrame);
          emit('domcontentloaded');
          emit('load');
          return Promise.resolve(there);
        }
        const refused = sent('refused');
        if (refused !== null) {
          unanswered = [{ url, status: 302, location: refused }];
          return Promise.reject(new Error('net::ERR_UNSAFE_REDIRECT'));
        }
        const redirect = sent('redirect');
        if (redirect !== null) {
          const moved = answer(url, 302, redirect);
          emit('request', moved.request());
          emit('response', moved);
          if (/^https?:/.test(redirect)) {
            emit('request', answer(redirect).request());
          }
          address = 'chrome-error://chromewebdata/';
          return Promise.reject(new Error('net::ERR_TUNNEL_CONNECTION_FAILED'));
        }
        // A redirect whose target never answers, the tab still on the page
        // before (review of #101): with `hop=` the step passes on it as a
        // hand's click does once the first 302 came, with `pending=` the
        // `goto` waits out its time.
        const hop = sent('hop') ?? sent('pending');
        if (hop !== null) {
          const moved = answer(url, 302, hop);
          emit('request', moved.request());
          emit('response', moved);
          if (/^https?:/.test(hop)) {
            emit('request', answer(hop).request());
          }
          if (sent('hop') !== null) {
            return Promise.resolve(moved);
          }
          return new Promise((_, reject) =>
            setTimeout(
              () => {
                reject(new Error(`Timeout ${String(options.timeout)}ms exceeded.`));
              },
              Math.min(options.timeout, 300),
            ),
          );
        }
        const ffsends = sent('ffsends');
        if (ffsends !== null) {
          // Firefox: the page is answered, its script sends the tab on
          // before `load`, nothing answers there, and no `load` comes.
          const first = answer(url);
          emit('request', first.request());
          address = url;
          history.push(url);
          emit('response', first);
          emit('request', answer(ffsends).request());
          address = ffsends;
          documentUri = `about:neterror?e=netReset&u=${encodeURIComponent(ffsends)}&c=UTF-8`;
          return new Promise((_, reject) =>
            setTimeout(
              () => {
                reject(new Error('Timeout exceeded'));
              },
              Math.min(options.timeout, 3000),
            ),
          );
        }
        const moves = sent('moves');
        const response = answer(url, url.includes('revalidated') ? 304 : 200);
        emit('request', response.request());
        if (url.includes('stray')) {
          // The page the tab still shows fetches and logs before this one answers.
          emit('response', fetched(site('/api/stray')));
          consoleLog.add({ level: 'info', source: 'console-api', text: 'stray', url: address });
        }
        const late = url.includes('asksin') ? tabs.asks(site('/api/late')) : null;
        address = url;
        history.push(url);
        emit('response', response);
        moved();
        late?.();
        const onward = sent('onward');
        if (onward !== null) {
          // The page sends the tab on before its load, to a page that loads
          // and sends it to a file: the driver's load never ends.
          setTimeout(() => {
            for (const to of [onward, site('/file.zip')]) {
              const there = answer(to);
              emit('request', there.request());
              emit('response', there);
              if (to === onward) {
                address = to;
                moved();
              } else {
                emit('download', { url: () => to });
              }
            }
          }, 20);
          return new Promise(() => undefined);
        }
        const opensApp = sent('opensapp');
        if (opensApp !== null) {
          // The page opens an app's link before its `load`, which never
          // comes (F290): `told`, as Chrome announces it, or not; `frame`, a
          // frame's; `via`, by a redirect, and `debugged`, by one of which
          // Chrome tells its debugger alone (F690), `debugged-late` behind
          // another that its driver did tell of. With `busy` an image of
          // the page stays on its way, though the driver called the network idle.
          complete = opensApp !== 'untold';
          loads = new Promise(() => undefined);
          emit('requestfinished', response.request());
          emit('domcontentloaded');
          if (url.includes('busy')) {
            emit('request', {
              ...answer(site('/late.png')).request(),
              resourceType: () => 'image',
              isNavigationRequest: () => false,
            });
          }
          if (opensApp === 'via') {
            const hop = answer(site('/launch'), 302, 'zoommtg://join');
            emit('request', hop.request());
            emit('response', hop);
            emit('requestfinished', hop.request());
            const last = answer('zoommtg://join', 200, undefined, hop.request()).request();
            emit('request', last);
            emit('requestfailed', last);
          } else if (opensApp.startsWith('debugged')) {
            const first = answer(site('/hop'), 302, site('/launch'));
            const behind = opensApp === 'debugged-late';
            if (behind) {
              emit('request', first.request());
              emit('response', first);
              emit('requestfinished', first.request());
            }
            const asked = answer(
              site('/launch'),
              200,
              undefined,
              behind ? first.request() : null,
            ).request();
            emit('request', asked);
            unanswered = [{ url: site('/launch'), status: 302, location: 'zoommtg://join' }];
            tabs.failure = 'net::ERR_ABORTED';
            emit('requestfailed', asked);
          } else if (opensApp !== 'untold') {
            const link = answer('zoommtg://join').request();
            const asked = opensApp === 'frame' ? { ...link, frame: () => ({}) as never } : link;
            emit('request', asked);
            emit('requestfailed', asked);
          }
          const next = sent('next');
          return new Promise((resolve, reject) => {
            setTimeout(() => {
              reject(new Error(`Timeout ${String(options.timeout)}ms exceeded.`));
            }, options.timeout);
            if (next !== null) {
              setTimeout(() => {
                const there = answer(next);
                const comes = () => {
                  emit('response', there);
                  if (url.includes('stalls')) {
                    // Its body does not come: the tab shows the page before.
                    return;
                  }
                  if (url.includes('breaks')) {
                    // Nor will it: the page before broke it off, and stays.
                    emit('requestfailed', there.request());
                    return;
                  }
                  address = next;
                  moved();
                  complete = true;
                  resolve(there);
                };
                emit('request', there.request());
                setTimeout(comes, url.includes('slowly') ? 3000 : 0);
              }, 1500);
            }
          });
        }
        const downloading = sent('downloading');
        if (downloading !== null) {
          tabs.asks(site('/api/own'))();
          const file = downloading.startsWith('own')
            ? url
            : site(downloading === 'frame' ? '/frame.zip' : '/file.zip');
          const ends = sent('ends');
          if (downloading !== 'frame' && downloading !== 'after') {
            // No browser fires the `load` of a page that went to a file
            // before it: the page only says that it is complete.
            loads = new Promise(() => undefined);
            complete = false;
            if (ends !== 'never' && ends !== 'crash') {
              setTimeout(() => {
                complete = true;
              }, 60);
            }
          }
          if (ends === 'late') {
            const last = tabs.asks(site('/api/last'));
            setTimeout(last, 900);
            setTimeout(() => {
              emit('requestfinished', response.request());
            }, 60);
          }
          if (ends === 'crash') {
            loads = sleep(60).then(() => Promise.reject(new Error('Page crashed')));
            loads.catch(() => undefined);
          }
          const begins = () => {
            const hop = downloading === 'via' ? answer(site('/to-file'), 302, file) : null;
            if (hop !== null) {
              emit('request', hop.request());
              emit('response', hop);
            }
            if (downloading !== 'frame') {
              const there = answer(file, 200, undefined, hop?.request() ?? null);
              emit('request', there.request());
              if (downloading.endsWith('early')) {
                emit('download', { url: () => file });
              }
              emit('response', there);
              tabs.asks(site('/api/between'))();
              emit('requestfailed', there.request());
            }
            if (!downloading.endsWith('early')) {
              // Chrome's driver names a download twice.
              emit('download', { url: () => file });
              emit('download', { url: () => file });
            }
          };
          setTimeout(begins, 20);
          if (downloading !== 'after') {
            return new Promise((resolve, reject) => {
              if (downloading === 'frame') {
                setTimeout(() => {
                  resolve(response);
                }, 300);
              } else {
                setTimeout(
                  () => {
                    reject(new Error('page.goto: Download is starting'));
                  },
                  downloading === 'cut' ? 20 : options.timeout,
                );
              }
            });
          }
        }
        emit('domcontentloaded');
        emit('load');
        const answersIn = sent('answersin');
        if (answersIn !== null) {
          setTimeout(() => {
            const there = answer(answersIn, 404);
            emit('request', there.request());
            emit('response', there);
          }, 100);
        }
        const line = sent('logs');
        if (line !== null) {
          consoleLog.add({ level: 'info', source: 'console-api', text: line, url });
        }
        if (moves !== null) {
          // The page's own script sends the tab on; nothing answers.
          emit('request', answer(moves).request());
          address = 'chrome-error://chromewebdata/';
        }
        const ffmoves = sent('ffmoves');
        if (ffmoves !== null) {
          // Firefox: the tab shows the address, its document is the error page.
          address = ffmoves;
          documentUri = `about:neterror?e=connectionFailure&u=${encodeURIComponent(ffmoves)}&c=UTF-8`;
        }
        holdFor = Number(sent('holds') ?? '0');
        refreshTo = sent('refreshes');
        readFailure = sent('readbreaks');
        cameFrom = null;
        const later = sent('later');
        if (later !== null) {
          setTimeout(() => {
            const there = answer(later);
            emit('request', there.request());
            address = later;
            history.push(later);
            title = 'Where it went';
            emit('response', there);
            moved();
          }, 150);
        }
        if (url.includes('polls')) {
          // The page fetches, and its answer's body takes a while.
          emit('response', fetched(site('/api/polls'), { ms: 300, first: () => undefined }));
        }
        stuck = url.includes('stuck') || url.includes('crash');
        const waits = sent('waits');
        if (waits !== null) {
          let asked = answer(waits);
          let commit: () => void = () => undefined;
          const ended = () => {
            committing = null;
            commit();
          };
          const arrive = () => {
            address = waits;
            history.push(waits);
            title = 'Where it went';
            emit('response', asked);
            moved();
            ended();
          };
          const after = (key: string, then: () => void) => {
            const ms = sent(key);
            if (ms !== null) {
              setTimeout(then, Number(ms));
            }
          };
          const ask = () => {
            // With `reads` the page answers its reads meanwhile, as Firefox's does.
            committing =
              sent('reads') === null
                ? new Promise<void>((resolve) => {
                    commit = resolve;
                  })
                : null;
            emit('request', asked.request());
            // A tarpit: the address answers with a redirect to itself every
            // `every` ms, `hops` times (review of #112).
            const every = Number(sent('every') ?? '0');
            for (let hop = 1; hop <= Number(sent('hops') ?? '0'); hop += 1) {
              setTimeout(() => {
                const moved = asked;
                emit('response', {
                  ...moved,
                  status: () => 302,
                  headers: () => ({ 'content-type': 'text/html', location: waits }),
                });
                // As patchright reports a hop: finished, before the next is
                // asked (the second review of #112).
                emit('requestfinished', moved.request());
                asked = answer(waits, 200, undefined, moved.request());
                emit('request', asked.request());
              }, every * hop);
            }
            after('answers', arrive);
            const shown = sent('nofollow');
            if (shown !== null) {
              const location = shown === '302' ? ' ' : site('/choice');
              asked = {
                ...asked,
                status: () => Number(shown),
                headers: () => ({ 'content-type': 'text/html', location }),
              };
              arrive();
              emit('requestfinished', asked.request());
            }
            after('breaks', () => {
              emit('requestfailed', asked.request());
              ended();
            });
            tabs.breakOff = () => {
              emit('requestfailed', asked.request());
              address = 'chrome-error://chromewebdata/';
              ended();
            };
            // Its answer read to the end with no response reported.
            after('finishes', () => {
              emit('requestfinished', asked.request());
              ended();
            });
          };
          // `asks=<ms>`: the page's script sends the tab on only that much later.
          const asks = sent('asks');
          if (asks === null) {
            ask();
          } else {
            setTimeout(ask, Number(asks));
          }
          if (sent('commits') === 'onheaders') {
            onHeaders = arrive;
          }
          // The page's script changes its own address meanwhile, a
          // same-document change (`history.replaceState`).
          after('relabels', () => {
            address = `${url.split('?')[0] ?? url}?moved#here`;
            moved();
          });
          // A download of another address: a link's, not the navigation's.
          after('downloads', () => {
            emit('download', { url: () => site('/other.zip') });
          });
        }
        if (url.includes('crash')) {
          setTimeout(() => {
            emit('crash');
          }, 20);
        }
        return Promise.resolve(response);
      },
      goBack: () => {
        const tells = tabs.onBack;
        tabs.onBack = null;
        if (tells !== null) {
          const gaveUp = tells(() => {
            history.pop();
            address = history.at(-1) ?? 'about:blank';
            committing = null;
            moved();
          });
          return gaveUp
            ? Promise.reject(new Error('page.goBack: net::ERR_ABORTED'))
            : Promise.resolve(null);
        }
        if ((history[history.length - 2] ?? '').includes('backaborts')) {
          // The page before is asked for again and answered with no page:
          // the browser breaks the way back off, the tab stays.
          return Promise.reject(new Error('page.goBack: net::ERR_ABORTED'));
        }
        if (history.length >= 2) {
          history.pop();
          const entry = history[history.length - 1] ?? 'about:blank';
          address = entry;
          moved();
          if (entry.includes('gone')) {
            // The page before is asked for again, and nothing answers now.
            emit('request', answer(entry).request());
            address = 'chrome-error://chromewebdata/';
          }
          const onBack = entry.startsWith('http')
            ? new URL(entry).searchParams.get('onback')
            : null;
          if (onBack !== null) {
            // The page comes back out of the browser's cache, no request,
            // and its own script sends the tab on at once; nothing answers.
            emit('request', answer(onBack).request());
          }
        }
        return Promise.resolve(null);
      },
      entryBefore: () =>
        Promise.resolve(history.length < 2 ? null : (history[history.length - 2] ?? null)),
      waitForSelector: (_selector: string, { timeout }: { timeout: number }) =>
        tabs.bare
          ? sleep(timeout).then(() =>
              Promise.reject(
                Object.assign(new Error(`Timeout ${timeout}ms exceeded`), { name: 'TimeoutError' }),
              ),
            )
          : sleep(tabs.appears).then(() => null),
      waitForLoadState: (_state, { timeout }) =>
        Promise.race([
          loads,
          sleep(timeout).then(() => Promise.reject(new Error(`Timeout ${timeout}ms exceeded`))),
        ]),
      // A page that has loaded and holds no text: every other read finds nothing.
      evaluate: (expression: string) => {
        const lookedAt = (uri: string) => {
          if (movesOnLook !== null) {
            const moved = answer(movesOnLook);
            movesOnLook = null;
            emit('request', moved.request());
            emit('response', moved);
          }
          return uri;
        };
        tabs.evaluated += 1;
        tabs.reads.push({ tab: number, what: expression });
        if (holdFor > 0 && expression === READ_DOCUMENT_URI) {
          // The first look at the document takes its time (F252).
          const ms = holdFor;
          holdFor = 0;
          return sleep(ms).then(() => reading((documentUri ?? address) as never));
        }
        if (expression.includes('innerWidth')) {
          if (refreshTo !== null) {
            // The meta refresh sends the tab on while the hand reads the page.
            const to = refreshTo;
            refreshTo = null;
            emit('request', answer(to).request());
            address = to;
            history.push(to);
            return Promise.reject(
              new Error(
                'page.evaluate: Execution context was destroyed, most likely because of a navigation',
              ),
            );
          }
          if (readFailure !== null) {
            return Promise.reject(new Error(readFailure));
          }
        }
        if (expression === READ_DOCUMENT_URI && Date.now() < tabs.mute) {
          return Promise.reject(new Error('page.evaluate: Execution context was destroyed'));
        }
        if (expression.includes('eventCounts')) {
          return reading((tabs.seen?.() ?? null) as never);
        }
        if (expression.includes("getEntriesByType('navigation')")) {
          const from = cameFrom ?? (written?.to === address ? written.from : address);
          const happens = tabs.whileAsked;
          tabs.whileAsked = null;
          happens?.();
          return reading({ from, born: tabs.born } as never);
        }
        return reading(
          (expression.includes('serviceWorker') && address.includes('served')
            ? 'served'
            : expression.endsWith('document.readyState')
              ? complete
                ? 'complete'
                : 'interactive'
              : expression === READ_DOCUMENT_URI
                ? lookedAt(documentUri ?? address)
                : expression === 'document.hasFocus()'
                  ? tabs.focused
                  : '') as never,
        );
      },
      click: (selector: string) => {
        // A link with `target=_blank`: the page opens a tab, which the
        // browser shows in front of it (F184).
        const blank = /^#blank-(.+)$/.exec(selector)?.[1];
        if (blank !== undefined) {
          driven.input.push('driver click');
          tabs.open(site(`/${blank}`));
          return Promise.resolve();
        }
        // A link to an address nothing answers: the tab is sent there, and
        // the browser shows its own error page (F102).
        const link = /^a\[href="(.+)"\]$/.exec(selector)?.[1];
        if (link === undefined) {
          return refuse('driver click')();
        }
        driven.input.push('driver click');
        emit('request', answer(link).request());
        address = 'chrome-error://chromewebdata/';
        history.push(address);
        return Promise.resolve();
      },
      hover: refuse('driver hover'),
      fill: refuse('driver fill'),
      selectOption: refuse('driver select'),
      keyboard: {
        press: (key) => {
          if (tabs.seen === null) {
            return refuse('driver key')();
          }
          driven.input.push(key);
          return Promise.resolve();
        },
      },
      mouse: { move: refuse('driver move'), wheel: refuse('driver wheel') },
      on: (event: string, listener: (value: never) => void) => {
        listeners.set(event, [...(listeners.get(event) ?? []), listener]);
        return page;
      },
    };
    return page;
  };
  let current = makePage();
  const device: InputDevice = {
    screen: { width: 1920, height: 1080 },
    pointerPosition: () => Promise.resolve({ x: 960, y: 540 }),
    pointerMove: refuse('pointer move'),
    buttonDown: refuse('button down'),
    buttonUp: refuse('button up'),
    wheelNotch: refuse('wheel notch'),
    levelsOf: () => ({ shift: false, altGr: false, onLayout: true, keycode: null, compose: null }),
    prepare: () => Promise.resolve({ characters: [] }),
    unprepare: () => Promise.resolve(),
    keyDown: refuse('key down'),
    keyUp: refuse('key up'),
    flush: () => Promise.resolve(),
    close: () => Promise.resolve(),
  };
  const driver: SessionDriver = {
    get page() {
      return current;
    },
    get readsWaitForCommit() {
      return tabs.readsWait;
    },
    get browserEnded() {
      return tabs.ended;
    },
    get appLinksUntold() {
      return tabs.untold;
    },
    classifyError: (thrown) => {
      const message = String(thrown);
      if (/ms exceeded|download is starting/i.test(message)) {
        const code = message.includes('exceeded') ? 'timeout' : 'aborted';
        return { code, message, net_error: null };
      }
      return message.includes('ERR_ABORTED')
        ? { code: 'aborted', message, net_error: 'ERR_ABORTED' }
        : { code: 'navigation_failed', message, net_error: 'ERR_NAME_NOT_RESOLVED' };
    },
    settleAfterFailure: () => {
      const settle = onSettle;
      onSettle = null;
      settle?.();
      return Promise.resolve();
    },
    stopLoading: (failed) => {
      tabs.stops.push(failed);
      return tabs.stop();
    },
    screenshot: () => Promise.reject(new Error('no screenshot in this test')),
    pdf: () => Promise.reject(new Error('no PDF in this test')),
    protocolOf: async (response) => {
      await wholes.get(response);
      return 'http/1.1';
    },
    console: consoleLog,
    cookies: () => Promise.resolve([]),
    setCookie: () => Promise.resolve(true),
    windowOrigin: () => ({ x: 0, y: 0 }),
    openInput: () => {
      driven.opened += 1;
      return Promise.resolve(device);
    },
    freshPage: () => {
      tabs.fresh += 1;
      current = makePage();
      return Promise.resolve();
    },
    unansweredRedirects: () => unanswered,
    gaveUpAt: () => tabs.gaveUpAt,
    shownHead: (response) =>
      Promise.resolve(
        response.status() === 304
          ? {
              status: 200,
              headers: [
                { name: 'Content-Type', value: 'text/html' },
                { name: 'ETag', value: '"v1"' },
              ],
            }
          : null,
      ),
    replacedStatus: (url) => (url.includes('chrome403') ? 403 : null),
    unshownAnswer: (url) =>
      url.includes('unkept') ? { status: 304, headers: [{ name: 'ETag', value: '"x"' }] } : null,
    otherTabs: () => tabs.opened.filter((entry) => !entry.closed).map((entry) => entry.tab),
    closeTab: (tab) => {
      for (const entry of tabs.opened) {
        entry.closed ||= entry.tab === tab;
      }
      tabs.focused ||= tabs.opened.every((entry) => entry.closed);
      return Promise.resolve();
    },
    front: () => {
      tabs.fronts += 1;
      tabs.focused = tabs.frontable;
      return Promise.resolve();
    },
    onOpenedTab: (listener) => {
      reportTab = listener;
    },
  };
  return { driver, driven, tabs };
}

/** A filter for the data the pages of these tests fetch. */
const JSON_DATA = { content_types: ['application/json'], max_bytes: 10_000 };

describe('the cookies a session is given (spec §6.4)', () => {
  it('deletes what expired, and says of each whether the browser still holds it', async () => {
    const { driver } = scriptedDriver();
    const holds = [
      { name: 'gone', domain: 'www.example.org' },
      { name: 'stays', domain: 'www.example.org' },
      // Not the host's own `other`, which is to go.
      { name: 'other', domain: '.example.org' },
    ].map((cookie) => ({ ...cookie, value: '1', path: '/', httpOnly: true, secure: true }));
    const parts = {
      driver: {
        ...driver,
        cookies: () => Promise.resolve(holds),
        // A browser may say that it took a cookie set in the past, or fail.
        setCookie: (cookie: Cookie) => {
          if (cookie.name === 'stays') {
            return Promise.resolve(true);
          }
          const at = holds.findIndex((held) => held.name === cookie.name && cookie.name === 'gone');
          if (at >= 0) {
            holds.splice(at, 1);
          }
          return Promise.reject(new Error('the cookie is expired'));
        },
      },
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    };
    const expired = (name: string): Cookie => ({
      name,
      value: '',
      domain: 'www.example.org',
      host_only: true,
      path: '/',
      secure: true,
      http_only: false,
      same_site: null,
      expires_at: '2020-01-01T00:00:00.000Z',
    });
    const answer = await new PageSession(parts).importState({
      origin: 'https://www.example.org',
      cookies: ['gone', 'stays', 'other'].map(expired),
    });
    expect(answer).toEqual({
      imported: 2,
      rejected: [{ name: 'stays', domain: 'www.example.org', reason: 'expired' }],
    });
  });

  it('counts a cookie that is ended and set again as the one it is', async () => {
    const { driver } = scriptedDriver();
    const cookie: Cookie = {
      name: 'sid',
      value: '2',
      domain: 'www.example.org',
      host_only: true,
      path: '/',
      secure: true,
      http_only: false,
      same_site: null,
      expires_at: null,
    };
    const ended = { ...cookie, value: '', expires_at: '2020-01-01T00:00:00.000Z' };
    const own = { ...cookie, domain: 'www.example.org', httpOnly: false, sameSite: 'Lax' };
    let set: [Cookie, Cookie | null][] = [];
    const given = (cookies: Cookie[]) => {
      set = [];
      return new PageSession({
        driver: {
          ...driver,
          cookies: () => Promise.resolve([own]),
          setCookie: (...of: [Cookie, Cookie | null]) => {
            set.push(of);
            return Promise.resolve(true);
          },
        },
        personaSeed: PERSONA_SEED,
        selftestPages: [],
        log: silentLog,
      }).importState({ origin: 'https://www.example.org', cookies });
    };
    expect(await given([ended, cookie])).toEqual({ imported: 1, rejected: [] });
    expect(set).toEqual([[cookie, ended]]);
    // Not where another cookie, or the same one ended, stands behind it.
    const other = { ...cookie, name: 'other' };
    const refused = { name: 'sid', domain: 'www.example.org', reason: 'expired' };
    for (const cookies of [
      [ended, other],
      [cookie, ended],
    ]) {
      expect(await given(cookies)).toEqual({ imported: 1, rejected: [refused] });
      expect(set).toEqual(cookies.map((one) => [one, null]));
    }
  });

  // An export says nothing of such a cookie, so Kage may take its own older
  // one for the only one there is.
  it('replaces and deletes none the browser holds and no export carries (F373)', async () => {
    const { driver } = scriptedDriver();
    const held = { domain: 'www.example.org', path: '/', httpOnly: true, secure: true };
    const set: string[] = [];
    const cookie = (name: string, change: Partial<Cookie> = {}): Cookie => ({
      name,
      value: 'older',
      domain: 'www.example.org',
      host_only: true,
      path: '/',
      secure: true,
      http_only: false,
      same_site: null,
      expires_at: null,
      ...change,
    });
    const answer = await new PageSession({
      driver: {
        ...driver,
        cookies: () =>
          Promise.resolve([
            { ...held, name: 'half', value: 'a\ud83dz' },
            { ...held, name: 'whole', value: '\ud83d\ude00' },
          ]),
        setCookie: ({ name, path: at }: Cookie) => {
          set.push(name + at);
          return Promise.resolve(true);
        },
      },
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    }).importState({
      origin: 'https://www.example.org',
      cookies: [
        cookie('half'),
        cookie('half', { value: '', expires_at: '2020-01-01T00:00:00.000Z' }),
        // The same name elsewhere is another cookie.
        cookie('half', { path: '/account' }),
        cookie('whole'),
      ],
    });
    expect(set).toEqual(['half/account', 'whole/']);
    const refused = { name: 'half', domain: 'www.example.org', reason: 'refused_by_browser' };
    expect(answer).toEqual({ imported: 2, rejected: [refused, refused] });
  });
});

describe('the cookies a session hands over (spec §6.4)', () => {
  const held = (name: string, change: Partial<BrowserCookie> = {}): BrowserCookie => ({
    name,
    value: 'v',
    domain: 'www.example.org',
    path: '/',
    httpOnly: true,
    secure: true,
    ...change,
  });
  const exported = async (holds: readonly BrowserCookie[]) => {
    const { driver } = scriptedDriver();
    const logged: unknown[][] = [];
    const answer = await new PageSession({
      driver: { ...driver, cookies: () => Promise.resolve([...holds]) },
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: { ...silentLog, warn: (...line: unknown[]) => void logged.push(line) },
    }).exportState({ origin: 'https://www.example.org' });
    return { answer, logged };
  };

  it('leaves out one the contract has no room for, and says how many (F367)', async () => {
    const longest = `/${'p'.repeat(2047)}`;
    const { answer, logged } = await exported([
      held('kept'),
      held('longest', { path: longest }),
      held('deep', { path: `${longest}p` }),
      // Another host's: no cookie of this export.
      held('elsewhere', { path: `${longest}p`, domain: 'example.com' }),
    ]);
    // What the server checks before it answers: one cookie too many of it
    // would cost the whole export.
    expect(ExportStateResponseSchema.safeParse(answer).error).toBeUndefined();
    expect(answer.cookies.map((cookie) => cookie.name)).toEqual(['kept', 'longest']);
    expect(logged).toEqual([[{ cookies: 1 }, expect.any(String)]]);
    expect(JSON.stringify(logged)).not.toMatch(/deep|pp/);
  });

  it('leaves out one the browser lists without a path: it sends it nowhere (F367)', async () => {
    const { answer, logged } = await exported([held('kept'), held('nowhere', { path: '' })]);
    expect(answer.cookies.map((cookie) => cookie.name)).toEqual(['kept']);
    expect(logged).toEqual([[{ cookies: 1 }, expect.any(String)]]);
  });

  it('leaves out one with half a character pair, and only that one (F373)', async () => {
    const { answer, logged } = await exported([
      held('kept', { value: '\ud83d\ude00' }),
      held('value', { value: 'a\ud83dz' }),
      held('name\ude00'),
      held('path', { path: '/\ud83d' }),
    ]);
    expect(answer.cookies.map((cookie) => cookie.name)).toEqual(['kept']);
    expect(logged).toEqual([[{ cookies: 3 }, expect.any(String)]]);
  });

  // One of the two is a partition's, and nothing says which: alone, it
  // would go to the site as its own.
  it('hands over neither of a cookie listed twice, where one holds half a pair (F373)', async () => {
    const { answer, logged } = await exported([
      held('twice', { value: 'a\ud83dz' }),
      held('twice', { value: 'whole' }),
      held('twice', { value: 'elsewhere', path: '/account' }),
    ]);
    expect(answer.cookies.map((cookie) => cookie.value)).toEqual(['elsewhere']);
    expect(logged).toEqual([[{ cookies: 2 }, expect.any(String)]]);
  });

  it('logs nothing of an export that leaves nothing out', async () => {
    const { answer, logged } = await exported([held('kept')]);
    expect(answer.cookies).toHaveLength(1);
    expect(logged).toEqual([]);
  });
});

describe('the tab a request runs in (F96)', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-tab-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
  const session = () => {
    const { driver, driven, tabs } = scriptedDriver();
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    return { session: new PageSession(parts), driver, driven, tabs };
  };
  const navigate = (on: PageSession, url: string, change: Partial<NavigateRequest> = {}) =>
    on.navigate({ url, wait: { until: 'load' }, capture, ...change }, env);
  const flow = async (on: PageSession, actions: FlowRequest['actions']) => {
    const events: FlowEvent[] = [];
    await on.flow({ actions, capture }, env, (event) => events.push(event));
    const steps = events.filter((event) => event.type === 'step');
    const final = events.find((event) => event.type === 'final');
    if (final === undefined) {
      throw new Error('the flow sent no final event');
    }
    return { steps, final };
  };

  it('names where a redirect still under way went, for the page it left only (review of #95 and #101)', async () => {
    const unansweredAfter = async (actions: FlowRequest['actions']) => {
      const { session: on } = session();
      const run = await flow(on, actions);
      return run.final.result.unanswered_url;
    };
    const a = site('/a');
    const later = site('/silent');
    // The redirect's last hop, from the page the tab still shows.
    expect(
      await unansweredAfter([
        { action: 'goto', url: a },
        { action: 'goto', url: site(`/r?pending=${encodeURIComponent(later)}`), timeout_ms: 1000 },
      ]),
    ).toBe(later);
    // A second navigation started while a redirect was still under way: it
    // left the page the tab shows, not the first hop's own 302 address.
    expect(
      await unansweredAfter([
        { action: 'goto', url: a },
        { action: 'goto', url: site(`/r1?hop=${encodeURIComponent(site('/first'))}`) },
        { action: 'goto', url: site(`/r2?pending=${encodeURIComponent(later)}`), timeout_ms: 1000 },
      ]),
    ).toBe(later);
    // No site of any request, and the page itself: nothing named.
    for (const target of ['data:text/html,nothing', 'javascript:void(0)', a]) {
      expect(
        await unansweredAfter([
          { action: 'goto', url: a },
          {
            action: 'goto',
            url: site(`/r?pending=${encodeURIComponent(target)}`),
            timeout_ms: 1000,
          },
        ]),
        target,
      ).toBeNull();
    }
  });

  it('names a navigation the page that came back started itself, and nothing the way back answered (review of #101)', async () => {
    const unansweredAfter = async (actions: FlowRequest['actions']) => {
      const { session: on } = session();
      const run = await flow(on, actions);
      expect(run.final).toMatchObject({ ok: true });
      return run.final.result.unanswered_url;
    };
    const nowhere = site('/silent');
    // The way back answered: the page that came back names nothing.
    expect(
      await unansweredAfter([
        { action: 'goto', url: site('/a') },
        { action: 'goto', url: site('/b') },
        { action: 'back', human: false },
      ]),
    ).toBeNull();
    // Its own script sent the tab on since: that departure is named.
    expect(
      await unansweredAfter([
        { action: 'goto', url: site(`/kept?onback=${encodeURIComponent(nowhere)}`) },
        { action: 'goto', url: site('/b') },
        { action: 'back', human: false },
      ]),
    ).toBe(nowhere);
  });

  it('reports nothing the page before fetched while a flow’s goto waited for its answer (review of #106)', async () => {
    const xhr = { content_types: ['application/json'], max_bytes: 10_000 };
    const fetchedAfter = async (to: string) => {
      const { session: on } = session();
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'goto', url: to },
          ],
          capture: { ...capture, xhr },
        },
        env,
        (event) => events.push(event),
      );
      const final = events.find((event) => event.type === 'final');
      expect(final).toMatchObject({ ok: true });
      return final?.result.xhr.map((entry) => entry.url) ?? null;
    };
    // The page answered at once.
    expect(await fetchedAfter(site('/b?stray'))).toEqual([]);
    // By a redirect: the tab still showed the page before between the hops.
    expect(await fetchedAfter(site(`/r?strayvia=${encodeURIComponent(site('/b'))}`))).toEqual([]);
  });

  it('reports a flow’s goto answered with no page as it stood, whatever the page before does while the capture is read (review of #106)', async () => {
    const xhr = { content_types: ['application/json'], max_bytes: 10_000 };
    const finalAfter = async (to: string) => {
      const { session: on } = session();
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'goto', url: to },
          ],
          capture: { ...capture, dom: false, xhr, console: true },
        },
        env,
        (event) => events.push(event),
      );
      const final = events.find((event) => event.type === 'final');
      if (final === undefined) {
        throw new Error('the flow sent no final event');
      }
      expect(final).toMatchObject({ ok: true });
      return final.result;
    };
    // The page before's own navigation is answered while the capture
    // looks at the document: the capture is still the answer with no page,
    // and carries nothing of the page before.
    const looked = site(`/nocontent?thenmoves=${encodeURIComponent(site('/elsewhere'))}`);
    expect(await finalAfter(looked)).toMatchObject({
      url: looked,
      final_url: looked,
      status: 204,
      error: { code: 'aborted' },
      xhr: [],
      console: [],
    });
    // Chrome's `304` it kept no page for: the redirects the page before
    // is sent on by later are no part of it.
    const unkept = site(`/unkept?thenrefused=${encodeURIComponent('file:///etc/hosts')}`);
    const { session: on } = session();
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'goto', url: unkept },
          { action: 'wait_for', ms: 150 },
        ],
        capture,
      },
      env,
      (event) => events.push(event),
    );
    expect(events.find((event) => event.type === 'final')).toMatchObject({
      ok: true,
      result: {
        url: unkept,
        final_url: unkept,
        status: 304,
        redirects: [],
        error: { code: 'aborted' },
      },
    });
    // Answered while the body of what the page before fetched comes: the
    // capture does not wait for that body, and is the answer too. It was a
    // mix of both, the status of the one at the address of the other.
    const late = site(`/nocontent?latemoves=${encodeURIComponent(site('/elsewhere'))}`);
    expect(await finalAfter(late)).toMatchObject({
      url: late,
      final_url: late,
      status: 204,
      error: { code: 'aborted' },
      xhr: [],
      console: [],
    });
  });

  it('reports nothing of the page the tab still shows for a typed address that brought none', async () => {
    const wanted = { ...capture, raw: true, xhr: JSON_DATA, console: true };
    for (const [stays, reads, status, error] of [
      ['204', true, 204, 'aborted'],
      ['file', true, 200, 'aborted'],
      ['hop', true, 302, 'timeout'],
      // Firefox answers the reads of the page before meanwhile.
      ['body', false, 200, 'timeout'],
      ['broken', false, 200, 'navigation_failed'],
      ['hop', false, 302, 'timeout'],
      ['never', true, null, 'timeout'],
      ['never', false, null, 'timeout'],
    ] as const) {
      const { session: on, tabs } = session();
      tabs.readsWait = reads;
      const before = await navigate(on, site('/a?logs=before'), { tab: 'job', capture: wanted });
      expect(before).toMatchObject({ title: 'A page', console: [{ text: 'before' }] });
      const url = site(`/b?stays=${stays}`);
      const result = await navigate(on, url, {
        tab: 'job',
        capture: { ...wanted, screenshot: { full_page: false, format: 'png' } },
      });
      expect(tabs.fresh).toBe(0);
      expect(result, `${stays} ${String(reads)}`).toMatchObject({
        url,
        final_url: url,
        status,
        error: { code: error },
        title: null,
        dom_html: null,
        screenshot: null,
        xhr: [],
        console: [],
        challenge: { vendors: [], script_hosts: [], iframe_hosts: [], interstitial: false },
      });
      // The file's own bytes are the answer's, not the page's.
      expect(result.raw_body === null).toBe(stays === 'never');
    }
  });

  it('still reports the page that came and failed after it, whatever address it gave itself', async () => {
    const { session: on } = session();
    await navigate(on, site('/a'), { tab: 'job', capture });
    const url = site('/b?stays=came');
    const result = await navigate(on, url, { tab: 'job', capture: { ...capture, console: true } });
    expect(result).toMatchObject({
      url,
      final_url: site('/moved'),
      status: 200,
      error: { code: 'timeout' },
      title: 'A page',
      console: [{ text: 'polled' }],
    });
    expect(result.dom_html).not.toBeNull();
  });

  it('reports nothing of a page that went on by itself to an answer with no page, which the result then is', async () => {
    const { session: on, tabs } = session();
    const wanted = { ...capture, xhr: JSON_DATA, console: true };
    setTimeout(() => {
      tabs.answers(site('/gone'), 204);
    }, 100);
    const result = await navigate(on, site('/y?polls&logs=first'), {
      capture: wanted,
      dwell_ms: 300,
    });
    expect(result).toMatchObject({
      final_url: site('/gone'),
      status: 204,
      title: null,
      dom_html: null,
      xhr: [],
      console: [],
    });
  });

  it('reports a page that a download began on while it loaded, and names the file where the page went to one (the review of #119)', async () => {
    const wanted = { ...capture, raw: true, xhr: JSON_DATA };
    for (const how of ['frame', 'self', 'cut', 'via', 'after', 'early', 'own', 'own-early']) {
      const { session: on } = session();
      const url = site(`/b?downloading=${how}`);
      const result = await navigate(on, url, {
        wait: { until: 'load', extra_ms: 100 },
        capture: wanted,
      });
      expect(result, how).toMatchObject({
        url,
        final_url: url,
        status: 200,
        error: null,
        title: 'A page',
        unanswered_url: how === 'frame' || how.startsWith('own') ? null : site('/file.zip'),
        // A file is an answer: every document listed has one.
        documents_unanswered: [],
      });
      // What the page fetches while the file is answered is the page's too.
      expect(
        result.xhr.map((entry) => entry.url),
        how,
      ).toEqual([site('/api/own'), ...(how === 'frame' ? [] : [site('/api/between')])]);
      expect(result.dom_html, how).not.toBeNull();
      expect(result.redirects, how).toEqual([]);
    }
  });

  it('goes on with a flow whose page sent the tab to a file before it had loaded (the review of #119)', async () => {
    for (const how of ['self', 'early']) {
      const { session: on } = session();
      const url = site(`/b?downloading=${how}`);
      const run = await flow(on, [
        { action: 'goto', url: site('/a') },
        { action: 'goto', url },
        { action: 'wait_for', ms: 50 },
      ]);
      expect(
        run.steps.map((step) => step.ok),
        how,
      ).toEqual([true, true, true]);
      expect(run.final.result, how).toMatchObject({
        final_url: url,
        status: 200,
        title: 'A page',
      });
    }
  });

  it('books what fails on a page after it sent the tab to a file to no file’s site (the second review of #119)', async () => {
    const { session: on } = session();
    for (const how of ['self', 'own']) {
      const failing = site(`/b?downloading=${how}&ends=never`);
      expect(await navigate(on, failing, { timeout_ms: 400 }), how).toMatchObject({
        final_url: failing,
        title: 'A page',
        error: { code: 'timeout' },
        unanswered_url: null,
        documents_unanswered: [],
      });
    }
    const run = await flow(on, [
      { action: 'goto', url: site('/b?downloading=after') },
      { action: 'wait_for', ms: 50 },
      { action: 'assert', text_contains: 'what it does not say' },
    ]);
    expect(run.steps.at(-1)?.ok).toBe(false);
    expect(run.final.result.unanswered_url).toBeNull();
  });

  it('names each document the tab asked for since the request began, and no address a script only wrote (F53)', async () => {
    const { session: on, tabs } = session();
    const moving = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      // A script sends the tab on, Firefox asks again after its proxy's
      // `407`, and the page writes another address into the bar.
      tabs.goes(site('/b#top'));
      tabs.goes(site('/b'));
      tabs.writes(site('/b/pushed'));
    }, 50);
    const moved = await moving;
    expect(moved.final_url).toBe(site('/b/pushed'));
    expect(moved.documents).toEqual([site('/a'), site('/b')]);
    expect(moved.documents_truncated).toBe(false);
    // The next request names its own.
    const next = await navigate(on, site('/c'));
    expect([next.documents, next.documents_truncated]).toEqual([[site('/c')], false]);
    // A page the browser kept is shown without a request: it is the last
    // document all the same, for what it shows was read from it.
    const back = navigate(on, site('/d'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      tabs.brings(site('/c'));
    }, 50);
    const kept = await back;
    expect([kept.final_url, kept.documents]).toEqual([site('/c'), [site('/d'), site('/c')]]);
  });

  it('says that it names not all the documents where the tab asked for more than it keeps (F53)', async () => {
    const { session: on, tabs } = session();
    const many = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      for (let page = 0; page < MAX_PAGE_DOCUMENTS + 5; page += 1) {
        tabs.goes(site(`/p${String(page)}`));
      }
    }, 50);
    const result = await many;
    expect(result.documents).toHaveLength(MAX_PAGE_DOCUMENTS);
    expect(result.documents[0]).toBe(site('/a'));
    // The one that was read has its place whatever is left out.
    expect(result.documents.at(-1)).toBe(site(`/p${String(MAX_PAGE_DOCUMENTS + 4)}`));
    expect(result.documents_truncated).toBe(true);
    // An address longer than a result may name is none it lists either.
    const long = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      tabs.goes(site(`/${'x'.repeat(MAX_URL_LENGTH)}`));
    }, 50);
    const cut = await long;
    expect([cut.documents, cut.documents_truncated]).toEqual([[site('/a')], true]);
    // Where a script wrote another address over it, nothing else would say
    // that the page came from there: what stands for it is no address.
    const hidden = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      tabs.goes(site(`/${'x'.repeat(MAX_URL_LENGTH)}`));
      tabs.writes(site('/short'));
    }, 50);
    const over = await hidden;
    expect(over.final_url).toBe(site('/short'));
    expect(over.documents).toHaveLength(2);
    expect(over.documents_truncated).toBe(true);
    expect(URL.canParse(over.documents[1] ?? '')).toBe(false);
    expect(PageResultSchema.parse(over)).toEqual(over);
    // One the tab went on from is left out, and what follows it is listed.
    const passed = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      tabs.goes(site(`/${'x'.repeat(MAX_URL_LENGTH)}`));
      tabs.goes(site('/b'));
    }, 50);
    const went = await passed;
    expect([went.documents, went.documents_truncated]).toEqual([[site('/a'), site('/b')], true]);
  });

  it('says which documents no answer came for, and lists no app a link opened (F53)', async () => {
    const { session: on, tabs } = session();
    const moving = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      // Chrome announces a document for an app's link and breaks it off.
      tabs.sendOn('zoommtg://join', true, true);
      // The page breaks the first address off by going to the next.
      tabs.sendOn(site('/off'));
      tabs.goes(site('/b'));
    }, 50);
    expect(await moving).toMatchObject({
      final_url: site('/b'),
      documents: [site('/a'), site('/off'), site('/b')],
      documents_truncated: false,
      documents_unanswered: [1],
      unanswered_url: null,
    });
  });

  it('names no app’s link as an address that never answered', async () => {
    for (const [link, named] of [
      ['mailto:a@shop.example', null],
      ['tel:+4930123', null],
      [site('/off'), site('/off')],
    ] as const) {
      const { session: on, tabs } = session();
      const visit = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
      setTimeout(() => {
        tabs.sendOn(link, true, true);
      }, 50);
      expect(await visit, link).toMatchObject({ final_url: site('/a'), unanswered_url: named });
    }
  });

  it('names where the tab went while the page was read, and that the list cannot say which was (F53)', async () => {
    const { session: on, tabs } = session();
    for (const [how, moves] of [
      // A script sends the tab on, or goes back to a page the browser kept.
      [
        'asks',
        () => {
          tabs.goes(site('/b'));
        },
      ],
      [
        'kept',
        () => {
          tabs.brings(site('/b'));
        },
      ],
    ] as const) {
      tabs.whileRead = moves;
      const moved = await navigate(on, site('/a'));
      expect(moved.documents, how).toEqual([site('/a'), site('/b')]);
      expect(moved.documents_truncated, how).toBe(true);
    }
    // It leaves for an address still to answer, and the page answers its
    // reads meanwhile, as Firefox's does: it says that it is the same one.
    tabs.readsWait = false;
    tabs.whileRead = () => {
      tabs.sendOn(site('/slow'));
    };
    const left = await navigate(on, site('/a'));
    expect(left.documents).toEqual([site('/a'), site('/slow')]);
    expect([left.documents_truncated, left.documents_unanswered]).toEqual([true, [1]]);
    tabs.goes(site('/a'));
    const still = await navigate(on, site('/a'));
    expect([still.documents, still.documents_truncated]).toEqual([[site('/a')], false]);
  });

  it('names the document that was read whatever the tab asked for while it was read (F53)', async () => {
    const { session: on, tabs } = session();
    const long = (name: string) => site(`/${name}?${'x'.repeat(MAX_URL_LENGTH)}`);
    const isWords = (listed: string | undefined) => !URL.canParse(listed ?? '');
    // Its address is longer than a result may name, a script wrote another
    // one over it, and an answer with no content comes while it is read.
    const wrote = navigate(on, site('/start'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      tabs.goes(long('private'));
      tabs.writes(site('/ok'));
      tabs.whileRead = () => {
        tabs.stalls(site('/204'), 204);
      };
    }, 50);
    const over = await wrote;
    expect(over.final_url).toBe(site('/ok'));
    expect(over.dom_html).not.toBeNull();
    expect(over.documents).toHaveLength(3);
    expect([over.documents[0], over.documents[2]]).toEqual([site('/start'), site('/204')]);
    expect(isWords(over.documents[1])).toBe(true);
    expect([over.documents_truncated, over.documents_unanswered]).toEqual([true, []]);
    expect(PageResultSchema.parse(over)).toEqual(over);
    // It stands in the last place of a list that is full. (The page answers its reads
    // while the tab waits for another, as Firefox's does.)
    tabs.readsWait = false;
    const full = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      for (let page = 1; page < MAX_PAGE_DOCUMENTS; page += 1) {
        tabs.goes(site(`/p${String(page)}`));
      }
      tabs.whileRead = () => {
        tabs.sendOn(site('/one'));
        tabs.stalls(site('/204'), 204);
      };
    }, 50);
    const many = await full;
    expect(many.documents).toHaveLength(MAX_PAGE_DOCUMENTS);
    expect(many.documents[0]).toBe(site('/a'));
    expect(many.documents.slice(-3)).toEqual([
      site(`/p${String(MAX_PAGE_DOCUMENTS - 1)}`),
      site('/one'),
      site('/204'),
    ]);
    expect([many.documents_truncated, many.documents_unanswered]).toEqual([
      true,
      [MAX_PAGE_DOCUMENTS - 2],
    ]);
    // The page went on to such an address and from there to the next: any of
    // them may be the one that was read.
    tabs.whileRead = () => {
      tabs.goes(long('between'));
      tabs.goes(site('/b'));
    };
    const between = await navigate(on, site('/a'));
    expect(between.documents).toHaveLength(3);
    expect(isWords(between.documents[1])).toBe(true);
    // As many of them as a result lists are all named. One more, and it says
    // so in place of what it leaves out: the first ones, which the text was
    // likeliest read from, and the last are named.
    const wanders = (pages: number) => () => {
      for (let page = 0; page < pages; page += 1) {
        tabs.goes(site(`/q${String(page)}`));
      }
    };
    const walk = (from: number, to: number) =>
      Array.from({ length: to - from }, (_, at) => site(`/q${String(from + at)}`));
    tabs.whileRead = wanders(MAX_PAGE_DOCUMENTS - 1);
    const all = await navigate(on, site('/a'));
    expect(all.documents).toEqual([site('/a'), ...walk(0, MAX_PAGE_DOCUMENTS - 1)]);
    expect(all.documents_truncated).toBe(true);
    for (const pages of [MAX_PAGE_DOCUMENTS, 3 * MAX_PAGE_DOCUMENTS]) {
      tabs.whileRead = wanders(pages);
      const wild = await navigate(on, site('/a'));
      expect(wild.documents, String(pages)).toHaveLength(MAX_PAGE_DOCUMENTS);
      expect(wild.documents.slice(0, -2)).toEqual([site('/a'), ...walk(0, MAX_PAGE_DOCUMENTS - 3)]);
      expect(isWords(wild.documents.at(-2)), String(pages)).toBe(true);
      expect(wild.documents.at(-1)).toBe(site(`/q${String(pages - 1)}`));
      expect([wild.documents_truncated, wild.documents_unanswered]).toEqual([true, []]);
      expect(PageResultSchema.parse(wild)).toEqual(wild);
    }
    // Nor does it lose one unsaid where the tab goes back to the one before.
    tabs.whileRead = () => {
      wanders(MAX_PAGE_DOCUMENTS)();
      tabs.goes(site(`/q${String(MAX_PAGE_DOCUMENTS - 3)}`));
      tabs.goes(site(`/q${String(MAX_PAGE_DOCUMENTS - 2)}`));
    };
    const returned = await navigate(on, site('/a'));
    expect(returned.documents.filter(isWords)).toHaveLength(1);
    // So it is of a page the browser had kept and showed without a request.
    const back = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      tabs.brings(site('/kept'));
      tabs.whileRead = wanders(3 * MAX_PAGE_DOCUMENTS);
    }, 50);
    const kept = await back;
    expect(kept.documents).toHaveLength(MAX_PAGE_DOCUMENTS);
    expect(kept.documents.slice(0, 3)).toEqual([site('/a'), site('/kept'), site('/q0')]);
    expect(isWords(kept.documents.at(-2))).toBe(true);
    // Nothing of it is left for the next page.
    const next = await navigate(on, site('/a'));
    expect([next.documents, next.documents_truncated]).toEqual([[site('/a')], false]);
  });

  describe('a way back from a page whose next one is still under way (F351, F352, F353)', () => {
    const FIRST = site('/hop1');
    const SECOND = site('/hop2');
    const SILENT = site('/silent');
    /**
     * Goes to a page and on to another, whose script then sends the tab to
     * `FIRST`, and back. `pending` gets that request as the way back
     * is about to begin; `back` tells what the driver does then, and `after`
     * happens once the way back is over.
     */
    const goingBack = async (
      on: PageSession,
      tabs: Tabs,
      pending: (first: DriverRequest) => void,
      back: (first: DriverRequest, went: () => void) => boolean,
      after: () => void = () => undefined,
    ) => {
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'goto', url: site('/onward') },
            { action: 'back', human: false, timeout_ms: 3000 },
          ],
          capture,
        },
        env,
        (event) => {
          events.push(event);
          if (event.type === 'step' && event.index === 1) {
            const first = tabs.answer(FIRST).request();
            tabs.reports('request', first);
            pending(first);
            tabs.onBack = (went) => back(first, went);
          } else if (event.type === 'step' && event.index === 2) {
            after();
          }
        },
      );
      const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
      const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
      if (final === undefined) {
        throw new Error('the flow sent no final event');
      }
      return { steps, final, result: final.result };
    };
    /** A redirect at `from` to `to`, as patchright reports it: the hop finished, then the next asked. */
    const hop = (tabs: Tabs, from: DriverRequest, to: string): DriverRequest => {
      const answered = tabs.answer(from.url(), 302, to, from.redirectedFrom() ?? undefined);
      tabs.reports('response', { ...answered, request: () => from });
      tabs.reports('requestfinished', from);
      const next = tabs.answer(to, 200, undefined, from).request();
      tabs.reports('request', next);
      return next;
    };
    const fails = (tabs: Tabs, asked: DriverRequest) => {
      tabs.failure = 'net::ERR_ABORTED';
      tabs.reports('requestfailed', asked);
    };
    const isBack = ({ steps, final, result }: Awaited<ReturnType<typeof goingBack>>) => {
      expect(steps.at(-1)).toMatchObject({ action: 'back', ok: true, error: null });
      expect(final.ok).toBe(true);
      expect(result).toMatchObject({
        error: null,
        status: 200,
        final_url: site('/a'),
        unanswered_url: null,
      });
    };

    it('names nothing of a last hop Chrome tells of with no redirect before it, once the load failed (measured on 155)', async () => {
      for (const when of ['going back', 'as the page is asked', 'as the result is read']) {
        const { session: on, tabs } = session();
        let second: DriverRequest | null = null;
        const tellsLast = () => {
          tabs.reports('request', tabs.answer(SILENT).request());
        };
        const run = await goingBack(
          on,
          tabs,
          (first) => {
            second = hop(tabs, first, SECOND);
          },
          (_, went) => {
            tabs.gaveUpAt = { from: SECOND, to: SILENT, hops: 2 };
            if (second !== null) {
              fails(tabs, second);
            }
            if (when === 'going back') {
              tellsLast();
            } else if (when === 'as the page is asked') {
              tabs.whileAsked = tellsLast;
            } else {
              tabs.whileRead = tellsLast;
            }
            went();
            return true;
          },
        );
        expect(run.steps.at(-1)?.error, when).toBeNull();
        isBack(run);
        expect(run.result.documents, when).toContain(SILENT);
      }
    });

    it('takes a page the tab is sent to by itself for its own, though a redirect led there before', async () => {
      const { session: on, tabs } = session();
      let second: DriverRequest | null = null;
      const run = await goingBack(
        on,
        tabs,
        (first) => {
          second = hop(tabs, first, SECOND);
        },
        (_, went) => {
          if (second !== null) {
            fails(tabs, second);
          }
          went();
          // The page that came back sends the tab there: no load that is over led there.
          tabs.gaveUpAt = null;
          tabs.reports('request', tabs.answer(SILENT).request());
          return true;
        },
      );
      expect(run.result).toMatchObject({ final_url: site('/a'), unanswered_url: SILENT });
    });

    it('knows such a hop by its load, where that led back to itself and another failed since', async () => {
      const { session: on, tabs } = session();
      let second: DriverRequest | null = null;
      const run = await goingBack(
        on,
        tabs,
        (first) => {
          second = hop(tabs, first, FIRST);
        },
        (_, went) => {
          tabs.gaveUpAt = { from: FIRST, to: FIRST, hops: 2 };
          if (second !== null) {
            fails(tabs, second);
          }
          went();
          return true;
        },
        () => {
          // The page that came back sends the tab on, which fails at once.
          const other = tabs.answer(site('/other')).request();
          tabs.reports('request', other);
          fails(tabs, other);
          tabs.reports('request', tabs.answer(FIRST).request());
        },
      );
      expect(run.result).toMatchObject({
        final_url: site('/a'),
        status: 200,
        unanswered_url: site('/other'),
      });
    });

    it('names such a hop where no way back left its load, unless the tab was sent elsewhere since', async () => {
      for (const elsewhere of [false, true]) {
        const { session: on, tabs } = session();
        const events: FlowEvent[] = [];
        await on.flow(
          { actions: [{ action: 'goto', url: site('/onward') }], capture },
          env,
          (event) => {
            events.push(event);
            if (event.type === 'step') {
              const first = tabs.answer(FIRST).request();
              tabs.reports('request', first);
              const second = hop(tabs, first, SECOND);
              tabs.gaveUpAt = { from: SECOND, to: SILENT, hops: 2 };
              fails(tabs, second);
              if (elsewhere) {
                const other = tabs.answer(site('/other')).request();
                tabs.reports('request', other);
                fails(tabs, other);
              }
              tabs.reports('request', tabs.answer(SILENT).request());
            }
          },
        );
        const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
        expect(final?.result.unanswered_url).toBe(elsewhere ? site('/other') : SILENT);
        if (!elsewhere) {
          // The load is over: nothing is waited for.
          expect(final?.result.error).toBeNull();
        }
      }
    });

    it('goes back to the page its next one, still unanswered, leads to as well', async () => {
      // The page's link leads to where the tab came from, and has not answered.
      const { session: on, tabs } = session();
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'goto', url: site('/onward') },
            { action: 'back', human: false, timeout_ms: 3000 },
          ],
          capture,
        },
        env,
        (event) => {
          events.push(event);
          if (event.type === 'step' && event.index === 1) {
            const home = tabs.answer(site('/a')).request();
            tabs.reports('request', home);
            tabs.onBack = (went) => {
              fails(tabs, home);
              setTimeout(went, 20);
              return true;
            };
          }
        },
      );
      const step = events.flatMap((event) => (event.type === 'step' ? [event] : [])).at(-1);
      expect(step).toMatchObject({ action: 'back', ok: true, error: null });
      const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
      expect(final?.result).toMatchObject({
        status: 200,
        final_url: site('/a'),
        unanswered_url: null,
      });
    });

    it.each([
      ['a page', 200],
      ['an error with no content', 404],
      ['a page, as the tab is looked at last', 200],
    ])(
      'takes %s the tab was on its way to for no page before, where the way back moved nothing (F734)',
      async (what, status) => {
        const { session: on, tabs } = session();
        // Firefox: the page before answers meanwhile, and nothing tells of the tab's history.
        tabs.readsWait = false;
        const began = Date.now();
        const run = await goingBack(
          on,
          tabs,
          () => undefined,
          (first) => {
            setTimeout(
              () => {
                tabs.comes(first, status, status === 404);
              },
              what.includes('last') ? 900 : 300,
            );
            return false;
          },
        );
        expect(Date.now() - began).toBeLessThan(2800);
        expect(run.steps.at(-1)).toMatchObject({
          action: 'back',
          ok: false,
          error: expect.stringContaining(
            status === 404
              ? `the browser could not load ${FIRST}`
              : `the tab did not go back: ${FIRST}, where it was on its way to, came first`,
          ) as string,
        });
        // The page's own answer is not lost with it.
        expect(run.result).toMatchObject({ status, final_url: FIRST, unanswered_url: null });
      },
    );

    it.each([
      'has not answered',
      'has just answered',
      'has just answered as a whole',
      'has just answered as a whole, and none was kept',
    ])(
      'goes back to a page at the address the tab was on its way to, where that %s (F734)',
      async (how) => {
        const { session: on, tabs } = session();
        tabs.readsWait = false;
        const events: FlowEvent[] = [];
        await on.flow(
          {
            actions: [
              { action: 'goto', url: FIRST },
              { action: 'goto', url: site('/onward') },
              { action: 'back', human: false, timeout_ms: 3000 },
            ],
            capture,
          },
          env,
          (event) => {
            events.push(event);
            if (event.type !== 'step' || event.index !== 1) {
              return;
            }
            tabs.born = 5;
            const again = tabs.answer(FIRST).request();
            tabs.reports('request', again);
            tabs.onBack = (went) => {
              if (how !== 'has not answered') {
                tabs.reports('response', { ...tabs.answer(FIRST), request: () => again });
              }
              if (how.includes('whole')) {
                // Nothing is left to break off as the tab goes back.
                tabs.reports('requestfinished', again);
              } else {
                fails(tabs, again);
              }
              if (how.endsWith('kept')) {
                const anew = tabs.answer(FIRST);
                tabs.reports('request', anew.request());
                tabs.reports('response', anew);
                tabs.born = 9;
              } else {
                // The browser kept it: it began before the page that is left.
                tabs.born = 2;
              }
              went();
              return false;
            };
          },
        );
        const step = events.flatMap((event) => (event.type === 'step' ? [event] : [])).at(-1);
        expect(step).toMatchObject({ action: 'back', ok: true, error: null });
        const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
        expect(final?.result).toMatchObject({
          error: null,
          status: 200,
          final_url: FIRST,
          unanswered_url: null,
        });
      },
    );

    it.each(
      (
        [
          ['Chrome', true],
          ['Firefox', false],
        ] as const
      ).flatMap(([engine, readsWait]) =>
        ['before the step', 'before its keys', 'as its keys go down', 'after its keys'].map(
          (when) => [engine, when, readsWait] as const,
        ),
      ),
    )(
      'fails where the page the tab was on its way to could not be loaded (%s, %s, F734)',
      async (_engine, when, readsWait) => {
        const { session: on, tabs } = session();
        tabs.readsWait = readsWait;
        let backs = 0;
        let asked: DriverRequest | null = null;
        const inside = on as unknown as {
          goBack(timeout: number, by?: (last: () => void) => Promise<void>): Promise<string>;
          page: { goBack(options: object): Promise<unknown> };
        };
        const goBack = inside.goBack.bind(on);
        // The hand waits for the page, asks, and presses.
        inside.goBack = (timeout) =>
          goBack(timeout, async (last) => {
            if (when === 'before its keys' && asked !== null) {
              refused(asked);
            }
            last();
            await inside.page.goBack({}).catch(() => undefined);
          });
        const refused = (first: DriverRequest) => {
          tabs.reports('response', { ...tabs.answer(FIRST, 404), request: () => first });
          tabs.failure = readsWait
            ? 'net::ERR_HTTP_RESPONSE_CODE_FAILURE'
            : 'NS_ERROR_NET_EMPTY_RESPONSE';
          tabs.reports('requestfailed', first);
          tabs.fallsTo(FIRST);
        };
        const run = await goingBack(
          on,
          tabs,
          (first) => {
            asked = first;
            if (when === 'before the step') {
              refused(first);
            }
          },
          (first, went) => {
            backs += 1;
            if (when === 'as its keys go down') {
              refused(first);
              // From there the tab goes back to the page the step began on.
              setTimeout(() => {
                tabs.brings(site('/onward'));
              }, 100);
            } else {
              went();
              tabs.failure = 'net::ERR_ABORTED';
              tabs.reports('requestfailed', first);
            }
            return false;
          },
        );
        if (when === 'after its keys') {
          isBack(run);
          return;
        }
        // Nothing goes back from a page like that, where it is there in time.
        expect(backs).toBe(when === 'as its keys go down' ? 1 : 0);
        expect(run.steps.at(-1)).toMatchObject({
          action: 'back',
          ok: false,
          error: expect.stringMatching(
            `^navigation_failed: the browser could not load ${FIRST}: `,
          ) as string,
        });
        if (when !== 'as its keys go down') {
          // This rig's Chrome does not say of its own page what it stands for: the parity test asks.
          const answered = readsWait ? {} : { status: 404 };
          expect(run.result).toMatchObject({ ...answered, final_url: FIRST });
        }
      },
    );

    it('goes back from the page left where that one came first', async () => {
      const { session: on, tabs } = session();
      const run = await goingBack(
        on,
        tabs,
        () => undefined,
        (first, went) => {
          // Its answer was on its way: the tab shows it, and goes back from there.
          tabs.reports('response', { ...tabs.answer(FIRST), request: () => first });
          tabs.reports('requestfinished', first);
          tabs.brings(FIRST);
          setTimeout(went, 300);
          return false;
        },
      );
      isBack(run);
    });

    it('names nothing of its redirects told as the page that came back is asked which it is', async () => {
      const { session: on, tabs } = session();
      let second: DriverRequest | null = null;
      const run = await goingBack(
        on,
        tabs,
        (first) => {
          second = hop(tabs, first, SECOND);
        },
        (_, went) => {
          went();
          tabs.whileAsked = () => {
            if (second !== null) {
              fails(tabs, hop(tabs, second, SILENT));
            }
          };
          return false;
        },
      );
      isBack(run);
      // The site was asked for it all the same.
      expect(run.result.documents).toContain(SILENT);
    });

    it('takes no redirect told after it went back for the answer of the page that came back', async () => {
      const { session: on, tabs } = session();
      let second: DriverRequest | null = null;
      const run = await goingBack(
        on,
        tabs,
        (first) => {
          second = hop(tabs, first, SECOND);
        },
        (_, went) => {
          went();
          return false;
        },
        () => {
          if (second !== null) {
            fails(tabs, hop(tabs, second, SILENT));
          }
        },
      );
      isBack(run);
    });

    it('takes no redirect told while it goes back for its own answer', async () => {
      const { session: on, tabs } = session();
      const run = await goingBack(
        on,
        tabs,
        () => undefined,
        (first, went) => {
          fails(tabs, hop(tabs, hop(tabs, first, SECOND), SILENT));
          // The tab shows the page before only a while later.
          setTimeout(went, 300);
          return true;
        },
      );
      isBack(run);
      expect(run.result.documents).toEqual(expect.arrayContaining([FIRST, SECOND, SILENT]));
    });

    it('goes back though the driver gives up at the load it broke off', async () => {
      const { session: on, tabs } = session();
      const run = await goingBack(
        on,
        tabs,
        () => undefined,
        (first, went) => {
          fails(tabs, first);
          setTimeout(went, 20);
          return true;
        },
      );
      isBack(run);
    });

    it('goes back from a page that was answered and is not shown yet', async () => {
      const { session: on, tabs } = session();
      const run = await goingBack(
        on,
        tabs,
        (first) => {
          tabs.reports('response', { ...tabs.answer(FIRST), request: () => first });
        },
        (first, went) => {
          fails(tabs, first);
          setTimeout(went, 20);
          return true;
        },
      );
      isBack(run);
    });

    it('fails where the way back itself is broken off or answered with no page, and says so', async () => {
      for (const status of [null, 204]) {
        const { session: on, tabs } = session();
        const run = await goingBack(
          on,
          tabs,
          () => undefined,
          (first) => {
            fails(tabs, first);
            const before = tabs.answer(site('/a'), status ?? 200);
            tabs.reports('request', before.request());
            if (status !== null) {
              tabs.reports('response', before);
            }
            fails(tabs, before.request());
            return true;
          },
        );
        const back = run.steps.at(-1);
        expect(back, String(status)).toMatchObject({ action: 'back', ok: false });
        expect(back?.error, String(status)).toContain('net::ERR_ABORTED');
        expect(run.result.final_url, String(status)).toBe(site('/onward'));
      }
    });

    it('names where the redirects told meanwhile lead where the tab did not go back', async () => {
      const { session: on, tabs } = session();
      const run = await goingBack(
        on,
        tabs,
        () => undefined,
        (first) => {
          hop(tabs, hop(tabs, first, SECOND), SILENT);
          return true;
        },
      );
      expect(run.steps.at(-1)).toMatchObject({ action: 'back', ok: false });
      expect(run.result).toMatchObject({
        final_url: site('/onward'),
        unanswered_url: SILENT,
      });
    });
  });

  it('names every document from the first look at the page on (F53)', async () => {
    const { session: on, tabs } = session();
    // The list is full as the page is asked which document it is, and the tab
    // is sent on before it says so and again after it.
    tabs.readsWait = false;
    const full = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      for (let page = 1; page < MAX_PAGE_DOCUMENTS; page += 1) {
        tabs.goes(site(`/p${String(page)}`));
      }
      tabs.whileAsked = () => {
        tabs.goes(site('/first'));
        tabs.goes(site('/second'));
      };
    }, 50);
    const moved = await full;
    expect(moved.documents).toHaveLength(MAX_PAGE_DOCUMENTS);
    const last = site(`/p${String(MAX_PAGE_DOCUMENTS - 1)}`);
    expect(moved.documents).toEqual(
      expect.arrayContaining([last, site('/first'), site('/second')]),
    );
    expect(moved.documents_truncated).toBe(true);
  });

  it('does not say how far it had gone back where the tab does not hold the page (F53)', async () => {
    const { session: on } = session();
    await navigate(on, site('/a'));
    const empty = await navigate(on, site('/nocontent'), {
      behavior: {
        seed: PERSONA_SEED,
        entry: { from_url: site('/elsewhere'), max_backs: 1 },
      },
    });
    expect(empty.error?.code).toBe('aborted');
    expect(empty.behavior?.entry).toMatchObject({ outcome: 'fell_back', backs: null });
  });

  it('takes a file named again for nothing new (the second review of #119)', async () => {
    const { session: on, tabs } = session();
    const file = site('/file.zip');
    const late = navigate(on, site('/b?downloading=after'), {
      wait: { until: 'load', extra_ms: 200 },
      capture: { ...capture, xhr: JSON_DATA },
    });
    // The address that answered with the file now answers with a page.
    setTimeout(() => {
      tabs.goes(file);
      tabs.asks(site('/api/of-it'))();
    }, 100);
    // A frame of it saves a file from the same address.
    setTimeout(() => {
      tabs.reports('download', { url: () => file });
    }, 150);
    expect(await late).toMatchObject({
      final_url: file,
      status: 200,
      title: 'A page',
      unanswered_url: null,
    });
  });

  it('keeps what a page brought back asked before its address changed again (the second review of #119)', async () => {
    const { session: on, tabs } = session();
    const wanted = { ...capture, dom: false, xhr: JSON_DATA };
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'goto', url: site('/b') },
        ],
        capture: wanted,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 1) {
          tabs.brings(site('/a'));
          tabs.brings(site('/a'));
        }
      },
    );
    const final = events.find((event) => event.type === 'final');
    const asked = site('/a/shown');
    expect(final?.result.xhr.map((entry) => entry.url)).toEqual([asked, asked]);
  });

  /** Data a page asks for and is answered with, and how often its body was read. */
  const dataOf = (url: string, body: () => Buffer) => {
    const asked = {
      url: () => url,
      method: () => 'GET',
      resourceType: () => 'fetch',
      isNavigationRequest: () => false,
      redirectedFrom: () => null,
    };
    const data = {
      asked,
      reads: 0,
      answered: {
        url: asked.url,
        status: () => 200,
        headers: () => ({ 'content-type': 'application/json; charset=utf-8' }),
        body: () => {
          data.reads += 1;
          return Promise.resolve(body());
        },
        request: () => asked,
      },
    };
    return data;
  };

  it('reads the bodies of as many responses as are kept, each up to its bytes, and counts the others', async () => {
    const { session: on, tabs } = session();
    const all = Array.from({ length: 5 }, (_, at) =>
      dataOf(site(`/api/${String(at)}`), () => Buffer.from('0123456789')),
    );
    setTimeout(() => {
      for (const { asked, answered } of all) {
        tabs.reports('request', asked);
        tabs.reports('response', answered);
      }
    }, 50);
    const result = await navigate(on, site('/a'), {
      wait: { until: 'load', extra_ms: 200 },
      capture: { ...capture, xhr: { ...JSON_DATA, max_bytes: 4, max_responses: 2 } },
    });
    expect(result.xhr).toEqual(
      ['/api/0', '/api/1'].map((address) => ({
        url: site(address),
        method: 'GET',
        kind: 'fetch',
        status: 200,
        content_type: 'application/json',
        body: { bytes: 10, truncated: true, encoding: 'utf8', data: '0123' },
      })),
    );
    expect(result.xhr_dropped).toBe(3);
    expect(all.map(({ reads }) => reads)).toEqual([1, 1, 0, 0, 0]);
  });

  it('has a driver that bounds what it unpacks read the bodies, and shows what it left out as none', async () => {
    const { session: on, tabs, driver } = session();
    const [cut, left] = ['/api/cut', '/api/left'].map((address) =>
      dataOf(site(address), () => Buffer.from('unused')),
    ) as [ReturnType<typeof dataOf>, ReturnType<typeof dataOf>];
    const asked: [string, number][] = [];
    const wants: boolean[] = [];
    let rawOver: AbortSignal | undefined;
    driver.wantBodies = (wanted) => {
      wants.push(wanted);
    };
    driver.boundedBody = (response, limit, signal) => {
      asked.push([new URL(response.url()).pathname, limit]);
      if (response.url() === left.asked.url()) {
        return Promise.resolve(null);
      }
      rawOver ??= signal;
      return Promise.resolve({ body: Buffer.from('0123456789'), size: 5000 });
    };
    setTimeout(() => {
      for (const data of [cut, left]) {
        tabs.reports('request', data.asked);
        tabs.reports('response', data.answered);
      }
    }, 50);
    const options = { ...capture, raw: true, xhr: { ...JSON_DATA, max_bytes: 4 } };
    const result = await navigate(on, site('/a'), {
      wait: { until: 'load', extra_ms: 200 },
      capture: options,
      max_body_bytes: 6,
    });
    expect(result.error).toBeNull();
    // The whole has more than was read of it, and says so.
    expect(result.raw_body).toMatchObject({ bytes: 5000, truncated: true, data: '012345' });
    expect(result.xhr.map(({ status, body }) => [status, body])).toEqual([
      [200, { bytes: 5000, truncated: true, encoding: 'utf8', data: '0123' }],
      [200, null],
    ]);
    expect(asked).toEqual([
      ['/api/cut', 4],
      ['/api/left', 4],
      ['/a', 6],
    ]);
    expect([cut.reads, left.reads]).toEqual([0, 0]);
    expect(rawOver?.aborted).toBe(true);
    expect(wants).toContain(true);
    // A page alone has nothing listed for it, and one left out is not there.
    driver.boundedBody = () => Promise.resolve(null);
    wants.length = 0;
    const alone = await navigate(on, site('/b'), { capture: { ...capture, raw: true } });
    expect(alone).toMatchObject({ error: null, raw_body: null });
    expect(new Set(wants)).toEqual(new Set([false]));
  });

  it('keeps the bodies of what a page asked, whichever pages the tab showed between', async () => {
    const wanted = { ...capture, dom: false, xhr: { ...JSON_DATA, max_responses: 2 } };
    const flowed = async (
      actions: Parameters<PageSession['flow']>[0]['actions'],
      then: (index: number, tabs: ReturnType<typeof session>['tabs']) => void,
    ) => {
      const { session: on, tabs } = session();
      const events: FlowEvent[] = [];
      await on.flow({ actions, capture: wanted }, env, (event) => {
        events.push(event);
        if (event.type === 'step') {
          then(event.index, tabs);
        }
      });
      const final = events.find((event) => event.type === 'final');
      return {
        whole: final?.result.xhr
          .filter((entry) => entry.body?.truncated === false)
          .map((entry) => entry.url),
        dropped: final?.result.xhr_dropped,
      };
    };
    const look = { action: 'extract' as const, capture: { ...capture, dom: false } };
    const rest = { action: 'wait_for' as const, ms: 60 };
    const pages = [
      { action: 'goto' as const, url: site('/a') },
      { action: 'goto' as const, url: site('/b') },
    ];
    // The page before is brought back and asks; then the one it took the place of.
    const back = await flowed([...pages, rest, look, rest, look, rest], (index, tabs) => {
      if (index === 1) {
        tabs.brings(site('/a'));
        tabs.asks(site('/a/2'))();
      } else if (index === 3) {
        tabs.brings(site('/b'));
      } else if (index === 5) {
        tabs.asks(site('/b/late'))();
      }
    });
    expect(back).toEqual({ whole: [site('/b/shown'), site('/b/late')], dropped: 0 });
    // An answer to the page left comes once the other is back.
    const pending = await flowed([...pages, rest], (index, tabs) => {
      if (index === 1) {
        const answered = tabs.asks(site('/b/pending'));
        tabs.brings(site('/a'));
        answered();
        tabs.asks(site('/a/2'))();
      }
    });
    expect(pending).toEqual({ whole: [site('/a/shown'), site('/a/2')], dropped: 0 });
  });

  it('reports a tab that closed while its page was read, not an empty page', async () => {
    const { session: on, tabs } = session();
    tabs.whileRead = () => {
      tabs.reports('close', undefined);
    };
    expect(await navigate(on, site('/a'), { capture })).toMatchObject({
      dom_html: null,
      error: { code: 'aborted', message: expect.stringContaining('closed') as string },
    });
  });

  it('keeps the bodies of the page a capture reads, however often it is loaded anew meanwhile', async () => {
    for (const loads of [1, 2, 3]) {
      const { session: on, tabs } = session();
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'wait_for', ms: 60 },
          ],
          capture: { ...capture, xhr: JSON_DATA },
        },
        env,
        (event) => {
          events.push(event);
          if (event.type === 'step' && event.index === 0) {
            tabs.asks(site('/a/data'))();
            tabs.whileRead = () => {
              for (let load = 0; load < loads; load += 1) {
                tabs.goes(site('/a'));
              }
            };
          }
        },
      );
      const final = events.find((event) => event.type === 'final');
      expect(final?.result.xhr.map((entry) => entry.body?.data)).toEqual(['{"polled":true}']);
    }
  });

  it('names the hosts of a page’s first 4000 scripts', async () => {
    const { session: on, tabs } = session();
    setTimeout(() => {
      for (let at = 0; at < 4100; at += 1) {
        const { asked } = dataOf(`https://s${String(at)}.test/app.js`, () => Buffer.alloc(0));
        tabs.reports('request', { ...asked, resourceType: () => 'script' });
      }
    }, 50);
    const { challenge } = await navigate(on, site('/a'), {
      wait: { until: 'load', extra_ms: 200 },
    });
    expect(challenge.script_hosts).toHaveLength(4000);
  });

  it('cuts the later bodies of a page where all are more than 64,000,000 bytes, and says so', async () => {
    const { session: on, tabs } = session();
    const all = Array.from({ length: 4 }, (_, at) =>
      dataOf(site(`/api/${String(at)}`), () => Buffer.alloc(30_000_000, 'd')),
    );
    setTimeout(() => {
      for (const { asked, answered } of all) {
        tabs.reports('request', asked);
        tabs.reports('response', answered);
      }
    }, 50);
    const { xhr } = await navigate(on, site('/a'), {
      wait: { until: 'load', extra_ms: 200 },
      capture: { ...capture, xhr: { ...JSON_DATA, max_bytes: 50_000_000 } },
    });
    expect(xhr.map(({ body }) => [body?.bytes, body?.truncated, body?.data.length])).toEqual([
      [30_000_000, false, 30_000_000],
      [30_000_000, false, 30_000_000],
      [30_000_000, true, 4_000_000],
      [30_000_000, true, 0],
    ]);
  });

  it('keeps as much of all the pages a flow left as of one, the latest first', async () => {
    const { session: on, tabs } = session();
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'wait_for', ms: 50 },
          { action: 'goto', url: site('/b') },
          { action: 'wait_for', ms: 50 },
          { action: 'back', human: false },
        ],
        capture: { ...capture, dom: false, xhr: { ...JSON_DATA, max_bytes: 50_000_000 } },
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && (event.index === 0 || event.index === 2)) {
          const data = dataOf(site(`/api/${String(event.index)}`), () =>
            Buffer.alloc(40_000_000, 'd'),
          );
          tabs.reports('request', data.asked);
          tabs.reports('response', data.answered);
        }
      },
    );
    const final = events.find((event) => event.type === 'final');
    expect(final?.result.final_url).toBe(site('/a'));
    const [body] = final?.result.xhr.map((entry) => entry.body) ?? [];
    expect([body?.bytes, body?.truncated, body?.data.length]).toEqual([
      40_000_000,
      true,
      24_000_000,
    ]);
  });

  it('fails a step the page got no input of, only once a page of the flow opened an app’s link (F413)', async () => {
    const seen: InputSeen = {
      born: 1,
      frames: '1 0',
      presses: 0,
      downs: 0,
      ups: 0,
      overs: 0,
      onTarget: null,
      overOther: false,
      otherAt: '',
      keysElsewhere: false,
      y: 0,
      end: 0,
      wheelElsewhere: false,
    };
    const press = { action: 'press', key: 'Tab', human: false } as const;
    const app = 'zoommtg://join';
    const byPage = (tabs: Tabs) => {
      tabs.sendOn(app, true, true);
    };
    const byNobody = () => undefined;
    const pressing = async (opens: (tabs: Tabs) => void, untold: boolean, arrives = false) => {
      const { session: on, tabs, driven } = session();
      tabs.seen = () => ({ ...seen, downs: arrives ? driven.input.length : 0 });
      tabs.untold = untold;
      const events: FlowEvent[] = [];
      const actions = [
        { action: 'goto', url: site('/a') },
        // The question stays over the tab, whatever page comes.
        { action: 'goto', url: site('/b') },
        press,
      ] as const;
      await on.flow({ actions: [...actions], capture }, env, (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          opens(tabs);
        }
      });
      const asked = tabs.reads.filter(({ what }) => what.includes('eventCounts')).length;
      return { asked, error: events.flatMap((e) => (e.type === 'step' ? [e.error] : [])).at(-1) };
    };
    const lost = await pressing(byPage, false);
    expect(lost.error).toBe(INPUT_LOST);
    // A frame's link brings the same question over the whole tab (F474).
    const byFrame = await pressing((tabs) => {
      tabs.frameFails(app);
    }, false);
    expect(byFrame.error).toBe(INPUT_LOST);
    // A key that came is asked about, and fails nothing.
    expect(await pressing(byPage, false, true)).toEqual({ asked: 2, error: null });
    // Nobody else is asked anything for it: no other flow, and not Firefox.
    expect(await pressing(byNobody, false)).toEqual({ asked: 0, error: null });
    expect(await pressing(byPage, true)).toEqual({ asked: 0, error: null });
    // Nor is one whose frame went somewhere else in vain.
    for (const to of [site('/gone'), 'blob:https://shop.example/1', 'data:text/plain,a']) {
      const elsewhere = await pressing((tabs) => {
        tabs.frameFails(to);
      }, false);
      expect(elsewhere, to).toEqual({ asked: 0, error: null });
    }
  });

  it('has the hand look for what Chrome hangs over a page only in a flow, and not over its question for an app (F636)', async () => {
    const looks = async (overPageUntold: boolean) => {
      const { session: on, tabs, driver } = session();
      Object.assign(driver, { overPageUntold });
      const inside = on as unknown as {
        flowTabs: { closing: Promise<unknown> | null };
        human(
          seed: string,
          visit: boolean,
        ): Promise<{ human: { parts: { cover: { untold(): boolean } } } }>;
      };
      const { human } = await inside.human('1f', false);
      const untold = () => human.parts.cover.untold();
      const said = [untold()];
      const actions = [
        { action: 'goto', url: site('/a') },
        { action: 'goto', url: site('/b') },
      ] as const;
      await on.flow({ actions: [...actions], capture }, env, (event) => {
        if (event.type === 'step' && event.index === 0) {
          said.push(untold());
          // The persona closes something of the browser's already: a second key would be the page's.
          inside.flowTabs.closing = Promise.resolve();
          said.push(untold());
          inside.flowTabs.closing = null;
          tabs.sendOn('zoommtg://join', true, true);
          said.push(untold());
        }
      });
      return [...said, untold()];
    };
    expect(await looks(true)).toEqual([false, true, false, false, false]);
    // Firefox.
    expect(await looks(false)).toEqual([false, false, false, false, false]);
  });

  it('takes a page for loaded that opened an app’s link before its load, told of or not (F290)', async () => {
    for (const how of ['told', 'untold']) {
      const { session: on, tabs } = session();
      tabs.untold = how === 'untold';
      const page = site(`/a?opensapp=${how}`);
      const began = Date.now();
      const opened = await navigate(on, page, { timeout_ms: 20_000 });
      expect(opened, how).toMatchObject({ final_url: page, status: 200, error: null });
      expect(opened.timing.load_ms, how).toBeNull();
      // Three seconds: a timer may be over a little before its time (F481).
      expect(Date.now() - began, how).toBeGreaterThan(2900);
      const run = await flow(on, [{ action: 'goto', url: page, timeout_ms: 20_000 }]);
      expect(run.steps[0], how).toMatchObject({ ok: true });
    }
  }, 30_000);

  it('gives a page as it is that sent its tab to an app by a redirect in Firefox (F689)', async () => {
    const page = site('/a');
    const visit = async (hops: (tabs: ReturnType<typeof scriptedDriver>['tabs']) => void) => {
      const { session: on, tabs } = session();
      tabs.readsWait = false;
      setTimeout(() => {
        // Of the page, before it is sent on and after.
        tabs.fetches(site('/before'), 1);
        hops(tabs);
        tabs.fetches(site('/after'), 1);
      }, 100);
      return navigate(on, page, {
        wait: { until: 'load', extra_ms: 900 },
        capture: { ...capture, xhr: { content_types: ['application/json'], max_bytes: 1000 } },
      });
    };
    for (const [to, failure] of [
      ['mailto:a@shop.example', null],
      ['tel:+4930123', 'NS_ERROR_UNKNOWN_PROTOCOL'],
      ['whatsapp://send?text=hi', 'NS_ERROR_UNKNOWN_PROTOCOL'],
    ] as const) {
      const stayed = await visit((tabs) => {
        tabs.bounces(site('/r'), to, failure, null);
      });
      expect(PageResultSchema.parse(stayed)).toEqual(stayed);
      expect(stayed, to).toMatchObject({
        final_url: page,
        status: 200,
        redirects: [],
        // Each in turn, and last the one the page was read from.
        documents: [page, site('/r'), page],
        documents_unanswered: [],
        unanswered_url: null,
        error: null,
      });
      expect(stayed.dom_html, to).toContain('A page');
      expect(
        stayed.xhr.map((record) => record.url),
        to,
      ).toEqual([site('/before'), site('/after')]);
    }
    // Where a site may send no browser is named as before, for Kage to refuse.
    const refused = await visit((tabs) => {
      tabs.bounces(site('/r'), 'file:///etc/hosts', 'NS_ERROR_DOM_BAD_URI', null);
    });
    expect(refused.redirects).toEqual([
      { url: site('/r'), status: 302, location: 'file:///etc/hosts' },
    ]);
  }, 20_000);

  it('takes a page for loaded that went to an app by a redirect before its load in Firefox (F690)', async () => {
    const page = site('/a?opensapp=untold');
    for (const [to, failure] of [
      ['mailto:a@shop.example', null],
      ['tel:+4930123', 'NS_ERROR_UNKNOWN_PROTOCOL'],
    ] as const) {
      const { session: on, tabs } = session();
      tabs.readsWait = false;
      tabs.untold = true;
      const leaves = () => {
        setTimeout(() => {
          tabs.bounces(site('/r'), to, failure, null);
        }, 100);
      };
      leaves();
      const opened = await navigate(on, page, { timeout_ms: 8000 });
      expect(opened, to).toMatchObject({
        final_url: page,
        status: 200,
        redirects: [],
        error: null,
      });
      leaves();
      const run = await flow(on, [{ action: 'goto', url: page, timeout_ms: 8000 }]);
      expect(run.steps[0], to).toMatchObject({ ok: true, error: null });
      expect(run.final.result, to).toMatchObject({ final_url: page, status: 200, redirects: [] });
    }
  }, 40_000);

  it('takes one for loaded whose redirect to an app Chrome tells its debugger alone (F690)', async () => {
    for (const how of ['debugged', 'debugged-late']) {
      const { session: on } = session();
      const page = site(`/a?opensapp=${how}`);
      const opened = await navigate(on, page, { timeout_ms: 8000 });
      expect(opened, how).toMatchObject({
        final_url: page,
        status: 200,
        redirects: [],
        // The redirect answered: no site is said to be silent.
        unanswered_url: null,
        error: null,
      });
      const run = await flow(on, [{ action: 'goto', url: page, timeout_ms: 8000 }]);
      expect(run.steps[0], how).toMatchObject({ ok: true, error: null });
    }
  }, 40_000);

  it('waits for where such a page goes on to a moment later (F290)', async () => {
    for (const how of ['told', 'untold', 'told&slowly', 'untold&slowly']) {
      const { session: on, tabs } = session();
      tabs.untold = how.startsWith('untold');
      const next = site('/next');
      const went = await navigate(on, site(`/a?opensapp=${how}&next=${encodeURIComponent(next)}`), {
        timeout_ms: 20_000,
      });
      expect(went, how).toMatchObject({ final_url: next, status: 200, error: null });
    }
  }, 30_000);

  it('waits on for a page that is only slow, or whose frame opened the app (F290)', async () => {
    for (const [how, untold] of [
      // Something is on its way still.
      ['untold&busy', true],
      // Or may be, held back by the page's service worker.
      ['untold&served', true],
      // The page it goes on to was answered, and the tab does not show it yet.
      [`untold&stalls&next=${encodeURIComponent(site('/next'))}`, true],
      [`told&stalls&next=${encodeURIComponent(site('/next'))}`, false],
      // Or never will.
      [`untold&breaks&next=${encodeURIComponent(site('/next'))}`, true],
      // Its last answer brought no page.
      ['via', false],
      // Nothing was announced, where a link would be.
      ['untold', false],
      ['frame', false],
    ] as const) {
      const { session: on, tabs } = session();
      tabs.untold = untold;
      const slow = await navigate(on, site(`/a?opensapp=${how}`), { timeout_ms: 6000 });
      expect(slow.error?.code, how).toBe('timeout');
    }
  }, 60_000);

  it('waits for the page that sent the tab to a file as asked (the second review of #119)', async () => {
    const { session: on } = session();
    const idle = await navigate(on, site('/b?downloading=self&ends=late'), {
      wait: { until: 'network_idle' },
      capture: { ...capture, xhr: JSON_DATA },
    });
    expect(idle.xhr.map((entry) => entry.url)).toContain(site('/api/last'));
  });

  it('fails at once where the page that sent the tab to a file crashes (the second review of #119)', async () => {
    const { session: on } = session();
    const began = Date.now();
    const crashed = await navigate(on, site('/b?downloading=self&ends=crash'), {
      timeout_ms: 20_000,
    });
    expect(crashed.error).not.toBeNull();
    expect(Date.now() - began).toBeLessThan(4000);
  });

  it('ends a flow’s goto with the page it was sent on to, where that one sent the tab to a file (the second review of #119)', async () => {
    const { session: on } = session();
    const there = site('/there');
    const began = Date.now();
    const run = await flow(on, [
      {
        action: 'goto',
        url: site(`/a?onward=${encodeURIComponent(there)}`),
        timeout_ms: 4000,
      },
    ]);
    expect(run.steps[0]).toMatchObject({ ok: true });
    expect(Date.now() - began).toBeLessThan(3000);
    expect(run.final.result).toMatchObject({ final_url: there, status: 200 });
  });

  it('keeps a flow on the page whose own address answered with a file (the second review of #119)', async () => {
    const { session: on } = session();
    const url = site('/b?downloading=own');
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url },
          { action: 'wait_for', ms: 50 },
        ],
        capture: { ...capture, xhr: JSON_DATA },
      },
      env,
      (event) => events.push(event),
    );
    const final = events.find((event) => event.type === 'final');
    expect(final).toMatchObject({ ok: true, result: { final_url: url, status: 200 } });
    expect(final?.result.xhr.map((entry) => entry.url)).toEqual([
      site('/api/own'),
      site('/api/between'),
    ]);
  });

  it('keeps a flow on the page whose own address answered with two files (the third review of #119)', async () => {
    const { session: on, tabs } = session();
    const url = site('/b?downloading=own');
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url },
          { action: 'wait_for', ms: 50 },
          { action: 'wait_for', ms: 50 },
        ],
        capture: { ...capture, xhr: JSON_DATA },
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 1) {
          tabs.answers(url, 201);
          tabs.reports('download', { url: () => url });
        }
      },
    );
    const final = events.find((event) => event.type === 'final');
    expect(final).toMatchObject({ ok: true, result: { final_url: url, status: 200 } });
    expect(final?.result.xhr.map((entry) => entry.url)).toContain(site('/api/own'));
  });

  it('gives a page the browser brought back what it asks and logs at once (the review of #119)', async () => {
    const { session: on, tabs } = session();
    const wanted = { ...capture, dom: false, xhr: JSON_DATA, console: true };
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'goto', url: site('/b') },
          { action: 'extract', capture: wanted },
          { action: 'extract', capture: wanted },
        ],
        capture: wanted,
      },
      env,
      (event) => {
        events.push(event);
        // By scripts of their own, with nothing that answers.
        if (event.type === 'step' && event.index === 1) {
          tabs.brings(site('/a'));
        }
        if (event.type === 'step' && event.index === 2) {
          tabs.brings(site('/b'));
        }
      },
    );
    const got = events.flatMap((event) => {
      if (event.type === 'acts') {
        return [];
      }
      const result = event.type === 'final' ? event.result : event.capture;
      return result === null
        ? []
        : [[result.final_url, result.xhr.map((x) => x.url), result.console.map((l) => l.text)]];
    });
    const of = (url: string) => [url, [`${url}/shown`], [`shown ${url}`]];
    expect(got).toEqual([of(site('/a')), of(site('/b')), of(site('/b'))]);
  });

  it('describes the page the tab shows where its next one is answered while a flow’s capture waits for data (the review of #119)', async () => {
    const { session: on, tabs } = session();
    tabs.readsWait = false;
    const url = site(`/y?polls&answersin=${encodeURIComponent(site('/there'))}`);
    const events: FlowEvent[] = [];
    await on.flow(
      { actions: [{ action: 'goto', url }], capture: { ...capture, xhr: JSON_DATA } },
      env,
      (event) => events.push(event),
    );
    expect(events.find((event) => event.type === 'final')).toMatchObject({
      result: { url, final_url: url, status: 200, xhr: [{ url: site('/api/polls') }] },
    });
  });

  it('reports a typed address answered with no page as it stands, whatever the page before does then (the review of #119)', async () => {
    const { session: on } = session();
    await navigate(on, site('/a'), { tab: 'job' });
    const url = site(`/nocontent?latemoves=${encodeURIComponent(site('/elsewhere'))}`);
    const result = await navigate(on, url, { tab: 'job', capture: { ...capture, xhr: JSON_DATA } });
    expect(result).toMatchObject({
      url,
      final_url: url,
      status: 204,
      error: { code: 'aborted' },
      xhr: [],
    });
  });

  it('counts no load of the page before as the next one’s (the review of #119)', async () => {
    const { session: on, tabs } = session();
    tabs.readsWait = false;
    await navigate(on, site('/a'), { tab: 'job' });
    const { timing } = await navigate(on, site('/b?lateload&stays=body'), { tab: 'job' });
    expect(timing).toMatchObject({ dom_content_loaded_ms: null, load_ms: null });
  });

  it('keeps no data of a page the tab left for the requests the driver still knows (the review of #119)', async () => {
    const { session: on, tabs } = session();
    await navigate(on, site('/a'), { tab: 'job', capture: { ...capture, xhr: JSON_DATA } });
    const bodies: WeakRef<Buffer>[] = [];
    const asked = {
      url: () => site('/api/kept'),
      method: () => 'GET',
      resourceType: () => 'fetch',
      isNavigationRequest: () => false,
      redirectedFrom: () => null,
    };
    const answered = {
      url: asked.url,
      status: () => 200,
      headers: () => ({ 'content-type': 'application/json' }),
      body: () => {
        const body = Buffer.from('{"kept":true}');
        bodies.push(new WeakRef(body));
        return Promise.resolve(body);
      },
      request: () => asked,
    };
    tabs.reports('request', asked);
    tabs.reports('response', answered);
    await navigate(on, site('/b'), { tab: 'job', capture: { ...capture, xhr: JSON_DATA } });
    setFlagsFromString('--expose-gc');
    const collect = runInNewContext('gc') as () => void;
    expect(bodies).toHaveLength(1);
    // The first request's wait for bodies holds its page for its 5 s at most.
    let kept = true;
    for (let looks = 0; kept && looks < 80; looks += 1) {
      await sleep(100);
      collect();
      kept = bodies.some((body) => body.deref() !== undefined);
    }
    expect(kept).toBe(false);
    // The driver's request lives on, and an answer to it is nobody's by now.
    setTimeout(() => {
      tabs.reports('response', answered);
      // Nor is one a redirect sent on since.
      const next = { ...asked, redirectedFrom: () => asked };
      tabs.reports('request', next);
      tabs.reports('response', { ...answered, request: () => next });
    }, 20);
    const after = await navigate(on, site('/c'), {
      tab: 'job',
      wait: { until: 'load', extra_ms: 60 },
      capture: { ...capture, xhr: JSON_DATA },
    });
    expect(after.xhr).toEqual([]);
  }, 30_000);

  it('gives each page of a flow the log lines written while the tab was on it', async () => {
    const { session: on } = session();
    const lines = { ...capture, dom: false, console: true };
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a?logs=one') },
          // The page before logs once more while the tab waits for this one.
          { action: 'goto', url: site('/b?stray&logs=two') },
          { action: 'extract', capture: lines },
          { action: 'back', human: false },
          { action: 'extract', capture: lines },
          { action: 'goto', url: site('/c?logs=three') },
        ],
        capture: lines,
      },
      env,
      (event) => events.push(event),
    );
    const said = events.flatMap((event) => {
      if (event.type === 'acts') {
        return [];
      }
      const result = event.type === 'final' ? event.result : event.capture;
      return result === null ? [] : [result.console.map((entry) => entry.text)];
    });
    expect(said).toEqual([['two'], ['one'], ['three']]);
  });

  it('gives data to the page that asked for it, whenever it comes', async () => {
    const { session: on, tabs } = session();
    const data = { ...capture, dom: false, xhr: JSON_DATA };
    const events: FlowEvent[] = [];
    const answers: (() => void)[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          // Asked by the page before, after the tab was sent on.
          { action: 'goto', url: site('/b?asksin') },
          { action: 'extract', capture: data },
          { action: 'back', human: false },
        ],
        capture: data,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          answers.push(tabs.asks(site('/api/of-a')));
        }
        if (event.type === 'step' && event.index === 1) {
          // The first page's data comes while the second is there.
          tabs.asks(site('/api/of-b'))();
          for (const come of answers) {
            come();
          }
        }
      },
    );
    const got = events.flatMap((event) => {
      if (event.type === 'acts') {
        return [];
      }
      const result = event.type === 'final' ? event.result : event.capture;
      return result === null ? [] : [result.xhr.map((entry) => entry.url)];
    });
    expect(got).toEqual([[site('/api/of-b')], [site('/api/of-a')]]);
  });

  it('reads the final page as every step’s: a navigation the page starts meanwhile is a document of its own (review of #106)', async () => {
    const xhr = { content_types: ['application/json'], max_bytes: 10_000 };
    const { session: on } = session();
    const events: FlowEvent[] = [];
    const there = site('/there');
    await on.flow(
      {
        actions: [{ action: 'goto', url: site(`/y?polls&later=${encodeURIComponent(there)}`) }],
        capture: { ...capture, xhr },
      },
      env,
      (event) => events.push(event),
    );
    // The page moved itself on while the final capture waited for the
    // body of what it fetched: what it fetched is not the next page's.
    expect(events.find((event) => event.type === 'final')).toMatchObject({
      ok: true,
      result: { final_url: there, status: 200, xhr: [] },
    });
  });

  it('reports a flow’s goto answered with no page as the answer, whatever page the tab shows, and only while it is the tab’s state (review of #106)', async () => {
    const finalOf = async (actions: FlowRequest['actions']) => {
      const { session: on } = session();
      const events: FlowEvent[] = [];
      await on.flow({ actions, capture }, env, (event) => events.push(event));
      return events.find((event) => event.type === 'final');
    };
    // The page before is Firefox's error page under the address it could
    // not load: none of that is the answer's.
    const empty = site('/nocontent');
    expect(
      await finalOf([
        { action: 'goto', url: site(`/a?ffmoves=${encodeURIComponent(site('/gone'))}`) },
        { action: 'goto', url: empty },
      ]),
    ).toMatchObject({
      ok: true,
      result: { url: empty, final_url: empty, status: 204, error: { code: 'aborted' } },
    });
    // A navigation of the page before was answered while the browser
    // settled: that is a document of its own, and the tab's page now.
    expect(
      await finalOf([
        { action: 'goto', url: site('/a') },
        {
          action: 'goto',
          url: site(`/nocontent?settleanswers=${encodeURIComponent(site('/next'))}`),
        },
      ]),
    ).toMatchObject({ ok: true, result: { status: 200, error: null } });
  });

  it('fails a way back from a redirect that led to an unkept 304 where the browser breaks it off (review of #106)', async () => {
    const { session: on } = session();
    const run = await flow(on, [
      { action: 'goto', url: site('/a?backaborts') },
      { action: 'goto', url: site('/b') },
      { action: 'goto', url: site(`/r?tounkept=${encodeURIComponent(site('/unkept'))}`) },
      { action: 'back', human: false },
    ]);
    // The redirect is over, answered with no page: the way back is no
    // way out of a redirect under way, and what broke it off is the step's.
    expect(run.steps.map((step) => [step.action, step.ok])).toEqual([
      ['goto', true],
      ['goto', true],
      ['goto', true],
      ['back', false],
    ]);
    expect(run.steps.at(-1)?.error).toContain('net::ERR_ABORTED');
  });

  it('ends a load the browser turns into a download at once, in the driver’s words (F120)', async () => {
    const { session: on } = session();
    const began = Date.now();
    const saved = await navigate(on, site('/saves-file'), { timeout_ms: 30_000 });
    // The engines read the driver's words as `aborted`; Kage reads them as
    // a file the site answered with.
    expect(saved.error?.message).toContain('Download is starting');
    expect(saved).toMatchObject({ dom_html: null, raw_body: null });
    expect(Date.now() - began).toBeLessThan(5_000);
  });

  it('starts every flow in a fresh tab: back at its start goes nowhere, on the second flow as on the first', async () => {
    const { session: on, driven, tabs } = session();
    // Within a flow the tab holds the pages the flow loaded, and the way
    // back leads to the one before.
    const first = await flow(on, [
      { action: 'goto', url: site('/a') },
      { action: 'goto', url: site('/b') },
      { action: 'back', human: false },
    ]);
    expect(first.steps.map((step) => [step.action, step.ok])).toEqual([
      ['goto', true],
      ['goto', true],
      ['back', true],
    ]);
    expect(first.final).toMatchObject({ ok: true });
    expect(first.final.result.final_url).toBe(site('/a'));
    expect(tabs.fresh).toBe(0);

    // The next flow finds none of them: its first way back has no page to
    // go back to, nothing moves, and the flow ends there.
    const second = await flow(on, [
      { action: 'goto', url: site('/c') },
      { action: 'back' },
      { action: 'extract', capture },
    ]);
    expect(tabs.fresh).toBe(1);
    expect(second.steps.map((step) => [step.action, step.ok, step.error])).toEqual([
      ['goto', true, null],
      [
        'back',
        false,
        `there is no page to go back to: the history of the tab ends at ${site('/c')}`,
      ],
    ]);
    expect(second.final).toMatchObject({ ok: false });
    expect(second.final.result.final_url).toBe(site('/c'));
    // Said before any key is pressed: the keys never went looking.
    expect(driven.input).toEqual([]);
    expect(driven.loaded).toEqual([site('/a'), site('/b'), site('/c')]);
  });

  it('goes back out of a layer the page gave an entry of its own and no address', async () => {
    for (const [after, error] of [
      [0, null],
      // Nothing moved, or the page gave itself the same entry again: there was one to go to (F734).
      [1, `the tab did not go back: it still shows ${site('/layer')}`],
    ] as const) {
      const { session: on, driver } = session();
      let place = 1;
      const evaluate = driver.page.evaluate.bind(driver.page);
      driver.page.evaluate = ((expression: string) =>
        expression === READ_SHOWN
          ? Promise.resolve({ from: site('/layer'), born: 1, place })
          : evaluate(expression)) as typeof evaluate;
      driver.page.entryBefore = () => Promise.resolve(site('/layer'));
      driver.page.goBack = () => {
        place = after;
        return Promise.resolve(null);
      };
      const run = await flow(on, [
        { action: 'goto', url: site('/layer') },
        { action: 'back', human: false },
      ]);
      expect(run.steps[1]).toMatchObject({ action: 'back', ok: error === null, error });
      expect(run.final.result).toMatchObject({ final_url: site('/layer'), status: 200 });
    }
  });

  it('lets a flow read nothing of the navigation before it', async () => {
    const { session: on, tabs } = session();
    const before = await navigate(on, site('/private'));
    expect(before.dom_html).toContain('A page');
    const run = await flow(on, [
      { action: 'extract', capture },
      { action: 'assert', selector: 'p' },
    ]);
    expect(tabs.fresh).toBe(1);
    expect(run.steps[0]?.capture).toMatchObject({
      final_url: 'about:blank',
      status: null,
      title: null,
      dom_html: null,
    });
    expect(run.steps[1]).toMatchObject({
      action: 'assert',
      ok: false,
      error: 'no element matches p',
    });
    expect(run.final.result).toMatchObject({ final_url: 'about:blank', dom_html: null });
  });

  it('goes on in the tab only for a navigation that names the tab the last one named', async () => {
    const { session: on, tabs } = session();
    // The tab a context begins with is fresh: the first request takes it as it is.
    await navigate(on, site('/crawl/1'), { tab: 'job-1' });
    expect(tabs.fresh).toBe(0);
    // A crawl's next page: the same tab, the page before still in it.
    await navigate(on, site('/crawl/2'), { tab: 'job-1' });
    expect(tabs.fresh).toBe(0);
    // Another crawl, and a request that names no tab: a fresh one each.
    await navigate(on, site('/crawl/other'), { tab: 'job-2' });
    expect(tabs.fresh).toBe(1);
    await navigate(on, site('/plain'));
    expect(tabs.fresh).toBe(2);
    // The nameless request left the tab nobody's: the crawl does not find its pages again.
    await navigate(on, site('/crawl/3'), { tab: 'job-2' });
    expect(tabs.fresh).toBe(3);
    // A flow names no tab, and leaves it nobody's.
    await flow(on, [{ action: 'goto', url: site('/flow') }]);
    expect(tabs.fresh).toBe(4);
    await navigate(on, site('/crawl/4'), { tab: 'job-2' });
    expect(tabs.fresh).toBe(5);
  });
});

describe('a tab a flow’s page opens (F184)', () => {
  /** Time for a step in which the persona looks at a tab and goes back to its page once (F533). */
  const LOOKED = HUMAN_BOUNDS.emptyTabMs[1] + 1000;
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-opened-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
  const session = () => {
    const { driver, tabs } = scriptedDriver();
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    return { session: new PageSession(parts), tabs, driver };
  };
  const flow = async (on: PageSession, actions: FlowRequest['actions']) => {
    const events: FlowEvent[] = [];
    await on.flow({ actions, capture }, env, (event) => events.push(event));
    const steps = events.filter((event) => event.type === 'step');
    const final = events.find((event) => event.type === 'final');
    if (final === undefined) {
      throw new Error('the flow sent no final event');
    }
    return { steps, final };
  };

  it('names a tab that closed itself before the step ended, once, and none of a request before (F553)', async () => {
    const { driver, tabs } = scriptedDriver();
    let report: Parameters<typeof driver.onOpenedTab>[0] = () => undefined;
    const listens = driver.onOpenedTab.bind(driver);
    driver.onOpenedTab = (listener) => {
      report = listener;
      listens(listener);
    };
    const own = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    const opens: (() => void)[] = [
      // It loads, is reported and closes.
      () => {
        report(true);
        tabs.open(site('/closes'));
        for (const entry of tabs.opened) {
          entry.closed = true;
        }
      },
      // The browser begins to open it, and reports it only as it closes.
      () => {
        report(true);
        report(false, { url: () => site('/closed') });
      },
      // It closed before any document came.
      () => {
        report(true);
        report(false, { url: () => '' });
      },
      // More than a step can name.
      () => {
        for (let nth = 0; nth < 101; nth += 1) {
          report(true);
          report(false, { url: () => site('/many') });
        }
      },
      // Closed, and this flow began to open none for it: of the request before.
      () => {
        report(false, { url: () => site('/before') });
      },
      () => undefined,
    ];
    Object.assign(driver.page.keyboard, {
      press: () => {
        opens.shift()?.();
        return Promise.resolve();
      },
    });
    const press = { action: 'press', key: 'Enter', human: false } as const;
    const { steps } = await flow(own, [
      { action: 'goto', url: site('/a') },
      ...opens.map(() => press),
    ]);
    expect(steps.map((step) => step.error)).toEqual(steps.map(() => null));
    expect(steps.map((step) => [step.opened_tabs[0], step.opened_tabs.length])).toEqual([
      [undefined, 0],
      [site('/closes'), 1],
      [site('/closed'), 1],
      [undefined, 0],
      [site('/many'), 100],
      [undefined, 0],
      [undefined, 0],
    ]);
  }, 20_000);

  it('names no window of the browser’s in the words of a step that met none', async () => {
    const { session: on, driver } = session();
    const refuses = { press: () => Promise.reject(new Error('no such key')) };
    Object.assign(driver.page.keyboard, refuses);
    Object.assign(driver, {
      dialog: {
        // The clock ticks while it is asked.
        open: () => {
          const until = Date.now() + 2;
          while (Date.now() < until) {
            // Nothing else.
          }
          return false;
        },
        giveKeys: () => Promise.resolve(false),
        takeKeys: () => Promise.resolve(),
      },
    });
    const { steps } = await flow(on, [
      { action: 'goto', url: site('/a') },
      { action: 'press', key: 'Enter', human: false },
    ]);
    expect(steps.at(-1)?.error).toBe('no such key');
  });

  it('fails a key sent as the browser ended, and no other (F541)', async () => {
    for (const ends of [true, false]) {
      const { session: on, driver, tabs } = session();
      const { keyboard } = driver.page;
      Object.assign(keyboard, {
        press: () => {
          tabs.ended = ends;
          return Promise.resolve();
        },
      });
      const { steps } = await flow(on, [
        { action: 'goto', url: site('/a') },
        { action: 'press', key: 'Enter', human: false },
      ]);
      expect(steps.map((step) => step.ok)).toEqual([true, !ends]);
      if (ends) {
        expect(steps[1]?.error).toContain('browser_ended');
      }
    }
  });

  it('gives the page a moment to have a choice, and takes one that sends the tab on for made (F528)', async () => {
    const { session: on, driver, tabs } = session();
    await flow(on, [{ action: 'goto', url: site('/a') }]);
    const { page } = driver;
    const evaluate = page.evaluate.bind(page);
    let says = (): Promise<string | null> => Promise.resolve(null);
    let looks = 0;
    Object.assign(page, {
      evaluate: (expression: string) => {
        if (!expression.includes('kageChoice')) {
          return evaluate(expression);
        }
        looks += 1;
        return says();
      },
    });
    const other = () =>
      (
        on as unknown as { otherChoice(selector: string, value: string): Promise<string | null> }
      ).otherChoice('#s', 'v');
    // Another process of the browser's has the list: the page has the choice a little later.
    says = () => Promise.resolve(looks < 4 ? 'w' : null);
    expect([await other(), looks]).toEqual([null, 4]);
    says = () => Promise.resolve('w');
    const began = Date.now();
    expect(await other()).toBe('w');
    expect(Date.now() - began).toBeGreaterThanOrEqual(990);
    // A page that is busy with it is waited for.
    says = () => sleep(1300).then(() => null);
    expect(await other()).toBeNull();
    // The document goes, or the read waits for the next one.
    says = () => new Promise(() => undefined);
    setTimeout(() => {
      tabs.sendOn(site('/b'), false, true);
    }, 100);
    const sent = Date.now();
    expect(await other()).toBeNull();
    expect(Date.now() - sent).toBeLessThan(900);
  }, 20_000);

  it('is none where a Tab of the driver’s left the page: the hand goes back, and the step says so', async () => {
    for (const [key, back] of [
      ['Tab', ['Shift', 'Tab']],
      ['Shift+Tab', ['Tab']],
    ] as const) {
      const { session: on, tabs, driver } = session();
      const pressed: string[] = [];
      Object.assign(driver.page, {
        keyboard: {
          press: () => {
            // The browser's own buttons have the keys now, not the page.
            tabs.focused = false;
            return Promise.resolve();
          },
        },
      });
      const device = await driver.openInput();
      driver.openInput = () =>
        Promise.resolve({
          ...device,
          keyDown: (down: string) => {
            pressed.push(down);
            tabs.focused = down === 'Tab';
            return Promise.resolve();
          },
          keyUp: () => Promise.resolve(),
        });
      const run = await flow(on, [
        { action: 'goto', url: site('/a') },
        { action: 'press', key, human: false },
        { action: 'press', key, human: false },
      ]);
      expect(run.steps.map((step) => step.error)).toEqual([null, '`Tab` left the page']);
      expect([pressed, tabs.focused]).toEqual([[...back], true]);
    }
  });

  it('is none where a Tab left the page for good: the flow ends there, and the next request has a fresh one', async () => {
    const { session: on, tabs, driver } = session();
    const pressed: string[] = [];
    const device = await driver.openInput();
    driver.openInput = () =>
      Promise.resolve({
        ...device,
        // The way back does not bring the page its focus.
        keyDown: (down: string) => {
          pressed.push(down);
          tabs.focused = false;
          return Promise.resolve();
        },
        keyUp: () => Promise.resolve(),
      });
    const freshPage = driver.freshPage.bind(driver);
    driver.freshPage = async () => {
      await freshPage();
      tabs.focused = true;
    };
    const run = await flow(on, [
      { action: 'goto', url: site('/a') },
      { action: 'press', key: 'Tab' },
      { action: 'press', key: 'a' },
    ]);
    expect(run.steps.map((step) => step.error)).toEqual([null, '`Tab` left the page']);
    expect(pressed).toEqual(['Tab', 'Shift', 'Tab']);
    expect([run.final.ok, tabs.fresh]).toEqual([false, 0]);
    const next = await flow(on, [{ action: 'goto', url: site('/a') }]);
    expect([next.final.ok, tabs.fresh, tabs.focused]).toEqual([true, 1, true]);
    expect(pressed).toHaveLength(3);
  });

  it('is reported by the step that opened it, kept behind the flow’s page, and closed with the flow', async () => {
    const { session: on, tabs } = session();
    // The round's flow (flows-02): a link that opens a tab, a wait, and
    // more steps on the page the flow is on.
    const run = await flow(on, [
      { action: 'goto', url: site('/a') },
      { action: 'click', selector: '#blank-terms', human: false },
      { action: 'wait_for', ms: 10 },
      { action: 'click', selector: 'a[href="https://www.example.org/b"]', human: false },
    ]);
    expect(run.steps.map((step) => [step.action, step.ok, step.opened_tabs])).toEqual([
      ['goto', true, []],
      ['click', true, [site('/terms')]],
      ['wait_for', true, []],
      ['click', true, []],
    ]);
    // The flow's page was put in front again once the persona had looked
    // at the tab, and had the focus for the next step.
    expect(tabs.fronts).toBeGreaterThanOrEqual(1);
    // The tab ended with the flow, before the flow said it was done.
    expect(tabs.opened).toEqual([expect.objectContaining({ url: site('/terms'), closed: true })]);
    expect(run.final.ok).toBe(true);
  });

  it('is put behind the page again before every step that acts, where nobody tells of one used again (F531)', async () => {
    for (const tells of [true, false]) {
      const { session: on, tabs, driver } = session();
      if (!tells) {
        // The page says that it has the focus whatever is in front of it.
        driver.mayBeBehind = () => tabs.opened.some((entry) => !entry.closed);
      }
      const fronts: number[] = [];
      const actions: FlowRequest['actions'] = [
        { action: 'goto', url: site('/a') },
        { action: 'click', selector: '#blank-terms', human: false },
        { action: 'wait_for', ms: 10 },
        { action: 'click', selector: 'a[href="https://www.example.org/b"]', human: false },
      ];
      let ok: boolean | null = null;
      await on.flow({ actions, capture }, env, (event) => {
        if (event.type === 'step') {
          fronts.push(tabs.fronts);
        } else if (event.type === 'final') {
          ({ ok } = event);
        }
      });
      expect(ok).toBe(true);
      // Nothing is asked of a browser with no other tab.
      expect(fronts[0]).toBe(0);
      const [opened = 0, later = 0] = [fronts[2], fronts[3]];
      expect(opened).toBeGreaterThan(0);
      expect(later > opened).toBe(!tells);
    }
  });

  it('is told of in words where its address is too long to name, and keeps the flow’s answer whole (F293)', async () => {
    const { session: on } = session();
    const long = 'x'.repeat(MAX_URL_LENGTH);
    const run = await flow(on, [
      { action: 'goto', url: site('/a') },
      { action: 'click', selector: `#blank-ad?${long}`, human: false },
      { action: 'wait_for', ms: 10 },
      { action: 'click', selector: `#blank-terms#${long}`, human: false },
    ]);
    // What the sidecar itself checks of every line before it sends it.
    for (const step of run.steps) {
      expect(FlowStepEventSchema.parse(step)).toEqual(step);
    }
    expect(run.steps.map((step) => step.opened_tabs)).toEqual([
      [],
      [`an address of more than ${String(MAX_URL_LENGTH)} characters at ${site('')}`],
      [],
      // Its fragment is sent to nobody: one too long only with it is named.
      [site('/terms')],
    ]);
    expect(run.final.ok).toBe(true);
  });

  it('names the origin of an address too long to name, as Kage reads it (F414)', () => {
    const cases = z
      .array(z.strictObject({ opened: z.string(), says: z.string(), host: z.string().nullable() }))
      .parse(
        JSON.parse(
          readFileSync(
            new URL('../../../../tests/fixtures/opened-tabs.json', import.meta.url),
            'utf8',
          ),
        ),
      );
    const long = 'x'.repeat(MAX_URL_LENGTH);
    const words = 'an address of more than 8192 characters';
    for (const { opened, says } of cases) {
      expect(nameable(opened + long), opened).toBe(says);
    }
    // An origin the words have no room for would break the answer again.
    const room = MAX_URL_LENGTH - `${words} at https://`.length;
    const host = (length: number) => `https://${'a'.repeat(length)}`;
    expect(nameable(`${host(room)}/${long}`)).toHaveLength(MAX_URL_LENGTH);
    expect(nameable(`${host(room + 1)}/${long}`)).toBe(words);
    // One that fits is named as it is.
    expect(nameable(`https://ads.example/${'x'.repeat(8172)}`)).toHaveLength(MAX_URL_LENGTH);
  });

  /** A flow of waits, none of which loads a page: one that does counts as focused meanwhile. */
  const waits = async (
    on: PageSession,
    first: FlowRequest['actions'],
    after: (nth: number) => void,
  ) => {
    let nth = 0;
    const events: FlowEvent[] = [];
    const actions = [
      { action: 'goto', url: site('/a') } as const,
      ...first,
      ...Array.from({ length: 6 }, () => ({ action: 'wait_for', ms: 10 }) as const),
    ];
    await on.flow({ actions, capture }, env, (event) => {
      events.push(event);
      if (event.type === 'step' && event.action === 'wait_for') {
        nth += 1;
        after(nth);
      }
    });
    return events.flatMap((event) => (event.type === 'step' ? [event.error] : []));
  };

  it('puts the page in front where it lost the focus to a window of no page, and fails the step where that stays (F282)', async () => {
    for (const back of [true, false]) {
      const { session: on, tabs } = session();
      tabs.frontable = back;
      // Lost twice: after the first wait and after the fourth.
      const errors = await waits(on, [], (nth) => {
        if (nth === 1 || nth === 4) {
          tabs.focused = false;
        }
      });
      if (back) {
        expect(errors).toEqual(Array(7).fill(null));
        expect(tabs.fronts).toBe(2);
      } else {
        // The keys of the next step would go to that window.
        expect(errors.slice(0, 2)).toEqual([null, null]);
        expect(errors.at(-1)).toBe("a window of the browser's stays in front of the flow's page");
        expect(errors.length).toBeLessThan(4);
      }
    }
  }, 20_000);

  it('closes the message a file that broke off leaves in front of the page, and presses nothing else away (F390)', async () => {
    for (const shows of [
      'the message',
      'a message but no still file',
      'one that goes by itself',
      'the address bar',
    ]) {
      const { session: on, tabs, driver } = session();
      const keys: string[] = [];
      let covered = false;
      let looks = 0;
      // The message stays over a page that is put in front; the address bar loses the keys.
      tabs.frontable = shows !== 'the message';
      driver.covered = () => {
        looks += covered ? 1 : 0;
        if (looks > 3 && shows === 'one that goes by itself') {
          covered = false;
          tabs.focused = true;
        }
        return Promise.resolve(covered && !tabs.focused);
      };
      Object.assign(driver, {
        downloads: {
          still: shows !== 'a message but no still file',
          begin: () => undefined,
          end: () => Promise.resolve(),
        },
      });
      const device = await driver.openInput();
      driver.openInput = () =>
        Promise.resolve({
          ...device,
          keyDown: (key: string) => {
            keys.push(`down ${key}`);
            covered = false;
            tabs.focused = true;
            return Promise.resolve();
          },
          keyUp: (key: string) => {
            keys.push(`up ${key}`);
            return Promise.resolve();
          },
        });
      // What each look at the page took of its step's time.
      const taken: (number | null)[] = [];
      const inside = on as unknown as { keepFront(within?: number): Promise<number | null> };
      const keepFront = inside.keepFront.bind(on);
      inside.keepFront = async (within) => {
        const took = await keepFront(within);
        taken.push(took);
        return took;
      };
      const errors: (string | null)[] = [];
      const wait = { action: 'wait_for', ms: 10 } as const;
      const goes = (to: string) => ({ action: 'goto', url: site(to) }) as const;
      await on.flow({ actions: [goes('/a'), wait, wait, goes('/b')], capture }, env, (event) => {
        if (event.type !== 'step') {
          return;
        }
        errors.push(event.error);
        if (event.index === 1) {
          covered = true;
          tabs.focused = false;
        } else if (event.index === 2) {
          // A step that only reads leaves it to the next that acts.
          expect(keys, shows).toEqual([]);
        }
      });
      // The look takes its time whatever it was at.
      expect(Math.max(...taken.map(Number)) > 600, shows).toBe(
        shows !== 'a message but no still file',
      );
      expect(errors, shows).toEqual(Array(4).fill(null));
      expect(keys, shows).toEqual(shows === 'the message' ? ['down Escape', 'up Escape'] : []);
      expect(tabs.fronts, shows).toBe(shows === 'one that goes by itself' ? 0 : 1);
    }
  }, 20_000);

  it.each([false, true])(
    'takes a page that a modal dialog alone keeps from the keys for one in front, a tab behind it: %s (F282)',
    async (behind) => {
      const { session: on, tabs, driver } = session();
      let withheld = false;
      let asked = 0;
      const otherTabs = driver.otherTabs.bind(driver);
      driver.otherTabs = () => {
        asked += withheld ? 1 : 0;
        return otherTabs();
      };
      driver.withheld = () => Promise.resolve(withheld);
      const click = behind
        ? [{ action: 'click', selector: '#blank-terms', human: false } as const]
        : [];
      let fronts = 0;
      const errors = await waits(on, click, (nth) => {
        if (nth === 1) {
          ({ fronts } = tabs);
          withheld = true;
          tabs.focused = false;
          tabs.frontable = false;
        }
      });
      expect(errors).toEqual(Array(7 + click.length).fill(null));
      expect(tabs.fronts).toBe(fronts);
      // No report of a tab is waited for: that asks for the tabs thirty times.
      expect(asked).toBeLessThan(30);
    },
  );

  /** A driver whose browser opens its file window at will, closed by a key where that has its keys. */
  const chooser = () => {
    const made = scriptedDriver();
    const { driver, tabs } = made;
    const now = { open: false, keys: false, closes: true, reopens: 0, refuses: 0 };
    const done: string[] = [];
    const began = Date.now();
    const at: number[] = [];
    driver.withheld = () => Promise.resolve(now.open);
    const dialog: NonNullable<SessionDriver['dialog']> = {
      name: 'the window to choose a file in',
      open: () => now.open,
      giveKeys: () => {
        now.keys = now.refuses === 0;
        now.refuses = Math.max(0, now.refuses - 1);
        done.push('given');
        return Promise.resolve(now.keys);
      },
      takeKeys: () => {
        now.keys = false;
        done.push('taken');
        return Promise.resolve();
      },
    };
    Object.assign(driver, { dialog });
    const openInput = driver.openInput.bind(driver);
    driver.openInput = async () => {
      const device = await openInput();
      return Object.assign(Object.create(device) as typeof device, {
        keyDown: (key: string) => {
          done.push(`${key}${now.keys ? '' : ' to the page'}`);
          at.push(Date.now() - began);
          if (now.keys && now.closes) {
            now.keys = false;
            now.open = now.reopens > 0;
            now.reopens = Math.max(0, now.reopens - 1);
            tabs.focused = !now.open;
          }
          return Promise.resolve();
        },
        keyUp: () => Promise.resolve(),
        flush: () => Promise.resolve(),
      });
    };
    const opens = () => {
      now.open = true;
      tabs.focused = false;
      at.push(Date.now() - began);
    };
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    return { session: new PageSession(parts), tabs, driver, now, done, at, opens };
  };

  it('closes the browser’s file window with one key after a look at it, and goes on (F292)', async () => {
    const { session: on, tabs, now, done, opens } = chooser();
    const errors = await waits(on, [], (nth) => {
      if (nth === 1) {
        opens();
      }
    });
    // The step after it only reads: the next that acts would close it.
    expect(errors).toEqual(Array(7).fill(null));
    expect(done).toEqual([]);
    const events: FlowEvent[] = [];
    const again = chooser();
    await again.session.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'goto', url: site('/b') },
          { action: 'goto', url: site('/a') },
        ],
        capture,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && events.length === 1) {
          again.opens();
        }
      },
    );
    expect(events.flatMap((event) => (event.type === 'step' ? [event.error] : []))).toEqual([
      null,
      null,
      null,
    ]);
    expect(again.done).toEqual(['given', 'Escape']);
    const [opened = 0, pressed = 0] = again.at;
    expect(pressed - opened).toBeGreaterThan(300);
    expect(pressed - opened).toBeLessThan(5000);
    expect([again.now.open, again.tabs.fronts, now.open, tabs.fronts]).toEqual([false, 0, true, 0]);
  }, 20_000);

  /** Runs a goto, and a step that acts, before which the file window opened. */
  const actBehind = async (made: ReturnType<typeof chooser>, timeout_ms = 30_000) => {
    const errors: (string | null)[] = [];
    await made.session.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'goto', url: site('/b'), timeout_ms },
        ],
        capture,
      },
      env,
      (event) => {
        if (event.type === 'step') {
          errors.push(event.error);
          if (errors.length === 1) {
            made.opens();
          }
        }
      },
    );
    return errors;
  };

  it('closes it again where the page opened another or a key did not reach it, three times at most (F292)', async () => {
    const reopened = chooser();
    reopened.now.reopens = 1;
    const refused = chooser();
    refused.now.refuses = 1;
    const stays = chooser();
    stays.now.closes = false;
    const [one, two, three] = await Promise.all([
      actBehind(reopened),
      actBehind(refused),
      actBehind(stays),
    ]);
    expect(one).toEqual([null, null]);
    expect(reopened.done).toEqual(['given', 'Escape', 'taken', 'given', 'Escape']);
    expect(two).toEqual([null, null]);
    // No key goes out while the window has not got the keys: the page would have it.
    expect(refused.done).toEqual(['given', 'taken', 'given', 'Escape']);
    expect(three[1]).toBe(
      "the window to choose a file in was closed 3 times and is still in front of the flow's page",
    );
    expect(stays.done).toEqual(Array(3).fill(['given', 'Escape', 'taken']).flat());
  }, 30_000);

  it('fails a step whose time the closing does not hold, and presses nothing once the flow is over (F292)', async () => {
    const made = chooser();
    expect((await actBehind(made, 100))[1]).toContain(
      "a tab or a window the page opened, or a message of the browser's, was still",
    );
    await sleep(3000);
    expect(made.done.filter((what) => what.startsWith('Escape'))).toEqual([]);
  }, 20_000);

  /** The same of Chrome's print preview: the page behind it stands still, and answers no read. */
  const previewer = (readLimitMs: number) => {
    const made = chooser();
    const { driver, now } = made;
    let still: () => void = () => undefined;
    Object.assign(driver, {
      dialog: {
        ...driver.dialog,
        name: 'the print preview',
        onStill: (listener: () => void) => {
          still = listener;
        },
        goTo: () => {
          made.done.push('gone there');
          return Promise.resolve();
        },
        comeBack: () => {
          made.done.push('back');
          return Promise.resolve();
        },
      },
      withheld: undefined,
      keys: () => Promise.resolve(!now.open),
    });
    const { page } = driver;
    const evaluate = page.evaluate.bind(page);
    const goesOn = async () => {
      while (now.open) {
        await sleep(20);
      }
    };
    Object.assign(page, {
      evaluate: (expression: string) =>
        now.open ? goesOn().then(() => evaluate(expression)) : evaluate(expression),
    });
    const openInput = driver.openInput.bind(driver);
    driver.openInput = async () => {
      const device = await openInput();
      return Object.assign(Object.create(device) as typeof device, {
        keyDown: async (key: string) => {
          await device.keyDown(key);
          if (now.open) {
            // The page prints again.
            still();
          }
        },
      });
    };
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const prints = () => {
      made.opens();
      still();
    };
    return { ...made, prints, session: new PageSession({ ...parts, readLimitMs }) };
  };

  /** How a flow ends whose second step only reads, and before which the page prints. */
  const readBehind = async (made: ReturnType<typeof previewer>) => {
    const events: FlowEvent[] = [];
    const actions: FlowRequest['actions'] = [
      { action: 'goto', url: site('/a') },
      { action: 'extract', capture: { ...capture, dom: true } },
    ];
    await made.session.flow({ actions, capture }, env, (event) => {
      events.push(event);
      if (events.length === 1) {
        made.prints();
      }
    });
    const last = events.at(-1);
    return last?.type === 'final' ? last.result : null;
  };

  it('closes the print preview at once and by hand, and a read under way waits for that and not for its limit (F579)', async () => {
    const made = previewer(200);
    expect(await readBehind(made)).toMatchObject({
      error: null,
      dom_html: expect.stringContaining('A page') as string,
    });
    // It may be over a window the page opened.
    expect(made.done.slice(0, 3)).toEqual(['gone there', 'given', 'Escape']);
    // The flow may be over before the persona is back.
    await vi.waitFor(() => {
      expect(made.done.at(-1)).toBe('back');
    });
    const [printed = 0, pressed = 0] = made.at;
    // After a look at it, which is longer than a read may take.
    expect(pressed - printed).toBeGreaterThan(300);
    expect(pressed - printed).toBeLessThan(5000);
  }, 20_000);

  it('closes the print preview of a page that prints again and again three times, and says what keeps it (F579)', async () => {
    const made = previewer(200);
    made.now.reopens = 20;
    const result = await readBehind(made);
    expect(result?.error?.message).toContain('the print preview is open over it');
    expect(made.done.filter((what) => what === 'Escape')).toHaveLength(3);
  }, 30_000);

  it('presses nothing in a fetch without a hand, and says what the page stands still behind (F579)', async () => {
    const made = previewer(200);
    const { page } = made.driver;
    const goto = page.goto.bind(page);
    Object.assign(page, {
      goto: async (...asked: Parameters<typeof goto>) => {
        const answer = await goto(...asked);
        made.prints();
        return answer;
      },
    });
    const result = await made.session.navigate(
      { url: site('/a'), wait: { until: 'load' }, capture },
      env,
    );
    expect(result.error?.message).toContain('the print preview is open over it');
    expect(made.done).toEqual([]);
  }, 20_000);

  /** The same beside the message of a file that broke off, which goes some time after its key. */
  const chooserAndMessage = (goesAfterMs = 0) => {
    const made = chooser();
    const { driver, tabs, now, done } = made;
    const message = { shown: false, keys: 0 };
    let looked: () => void = () => undefined;
    tabs.frontable = false;
    // As in Firefox: under a window to choose a file in the message has no keys.
    driver.covered = () => {
      const covered = message.shown && !now.open;
      if (covered) {
        looked();
      }
      return Promise.resolve(covered);
    };
    Object.assign(driver, {
      downloads: { still: true, size: 1, begin: () => undefined, end: () => Promise.resolve() },
    });
    const openInput = driver.openInput.bind(driver);
    driver.openInput = async () => {
      const device = await openInput();
      const keyDown = device.keyDown.bind(device);
      return Object.assign(Object.create(device) as typeof device, {
        keyDown: async (key: string) => {
          if (now.open || !message.shown) {
            await keyDown(key);
            tabs.focused = !now.open && !message.shown;
            return;
          }
          done.push(`${key} to the message`);
          setTimeout(() => {
            message.shown = false;
            tabs.focused = true;
          }, goesAfterMs);
        },
      });
    };
    return {
      ...made,
      message,
      /** Runs `then` at the first look that finds the message. */
      atMessage: (then: () => void) => {
        looked = () => {
          looked = () => undefined;
          then();
        };
      },
    };
  };

  it('closes a file window and the message of a broken file one after the other, with one key each (F292, F390)', async () => {
    const both = chooserAndMessage();
    both.message.shown = true;
    // The file window comes while the persona looks at the message.
    const between = chooserAndMessage();
    const openBetween = between.opens;
    between.message.shown = true;
    between.opens = () => {
      between.tabs.focused = false;
      between.atMessage(() => setTimeout(openBetween, 100));
    };
    // A file that stands still, and no message.
    const alone = chooserAndMessage();
    const [one, two, three] = await Promise.all(
      [both, between, alone].map((made) => actBehind(made)),
    );
    for (const [errors, made] of [
      [one, both],
      [two, between],
    ] as const) {
      expect(errors).toEqual([null, null]);
      expect(made.done.filter((what) => what !== 'taken')).toEqual([
        'given',
        'Escape',
        'Escape to the message',
      ]);
    }
    expect(three).toEqual([null, null]);
    expect(alone.done).toEqual(['given', 'Escape']);
  }, 30_000);

  /** One whose file broke off before the step that acts. */
  const messageAlone = (goesAfterMs = 0) => {
    const made = chooserAndMessage(goesAfterMs);
    made.opens = () => {
      made.message.shown = true;
      made.tabs.focused = false;
    };
    return made;
  };

  it('fails a step whose time the closing of a message does not hold, and presses nothing once the flow is over (F390)', async () => {
    const made = messageAlone();
    expect((await actBehind(made, 100))[1]).toContain("a message of the browser's, was still");
    await sleep(3000);
    expect(made.done).toEqual([]);
  }, 20_000);

  it('holds a button back while a message is there, though the file does not stand still yet, and fails where it stays (F390)', async () => {
    for (const how of ['stands still later', 'goes after a while', 'stays', 'no file']) {
      const made = messageAlone(how === 'goes after a while' ? 1500 : 0);
      const downloads = made.driver.downloads as unknown as { still: boolean; size: number };
      const inside = made.session as unknown as {
        keepFront(within?: number): Promise<number | null>;
        messageCleared(tabs: unknown): Promise<boolean>;
        flowTabs: { back: () => void };
      };
      const keepFront = inside.keepFront.bind(made.session);
      const cleared: unknown[] = [];
      inside.keepFront = async (within) => {
        if (made.message.shown && cleared.length === 0) {
          downloads.still = how === 'goes after a while';
          downloads.size = how === 'no file' ? 0 : 1;
          if (how === 'stands still later') {
            setTimeout(() => {
              downloads.still = true;
            }, 300);
          }
          // As the hand asks right before its button goes down.
          cleared.push(
            await inside.messageCleared(inside.flowTabs).catch((error: unknown) => String(error)),
          );
          made.message.shown = false;
          made.tabs.focused = true;
        }
        return keepFront(within);
      };
      await actBehind(made);
      expect(cleared, how).toEqual([
        how === 'stays'
          ? "FlowStepError: a message of the browser's stays in front of the flow's page"
          : how !== 'no file',
      ]);
      expect(made.done.length > 0, how).toBe(how !== 'stays' && how !== 'no file');
    }
  }, 40_000);

  it.each(['message', 'window'] as const)(
    'closes what a step that only reads left in front of the page before the page is printed: a %s (F292, F390)',
    async (what) => {
      for (const at of ['step', 'final']) {
        const made = what === 'message' ? messageAlone() : chooserAndMessage();
        const inFront: boolean[] = [];
        Object.assign(made.driver, {
          pdf: () => {
            inFront.push(!made.message.shown && !made.now.open);
            return Promise.resolve({ data: Buffer.from('%PDF-'), sideEffects: [] });
          },
        });
        const wait = { action: 'wait_for', ms: 10 } as const;
        const events: FlowEvent[] = [];
        await made.session.flow(
          {
            actions: [
              { action: 'goto', url: site('/a') },
              wait,
              wait,
              ...(at === 'step' ? [{ action: 'pdf', options: {} } as const] : []),
            ],
            capture: at === 'final' ? { ...capture, pdf: {} } : capture,
          },
          env,
          (event) => {
            events.push(event);
            if (event.type === 'step' && event.index === 1) {
              made.opens();
            }
          },
        );
        expect(events.every((event) => event.type !== 'step' || event.ok)).toBe(true);
        expect([at, inFront]).toEqual([at, [true]]);
        expect(made.done.filter((key) => key.startsWith('Escape'))).toHaveLength(1);
      }
    },
    20_000,
  );

  it('goes back to the page from a message as from a file window: the hand is on its way (F390)', async () => {
    const made = messageAlone();
    const inside = made.session as unknown as {
      keepFront(within?: number): Promise<number | null>;
      flowTabs: { back: () => void };
    };
    const keepFront = inside.keepFront.bind(made.session);
    let back = 0;
    inside.keepFront = (within) => {
      inside.flowTabs.back = () => {
        back += 1;
      };
      return keepFront(within);
    };
    expect(await actBehind(made)).toEqual([null, null]);
    expect([back, made.done]).toEqual([1, ['Escape to the message']]);
  }, 20_000);

  it('presses once for one message, however many see it (F390)', async () => {
    // The message stays for a while after the key: a second would find it there.
    const made = messageAlone(700);
    const inside = made.session as unknown as {
      keepFront(within?: number): Promise<number | null>;
    };
    const keepFront = inside.keepFront.bind(made.session);
    inside.keepFront = async (within) => {
      const took = await Promise.all([keepFront(within), keepFront(within), keepFront(within)]);
      return took[0];
    };
    expect(await actBehind(made)).toEqual([null, null]);
    expect(made.done).toEqual(['Escape to the message']);
  }, 20_000);

  it('acts again only once a window that began to open is no more on its way and the page has the keys (F282)', async () => {
    const { session: on, tabs, driver } = session();
    let came = 0;
    let keys = true;
    driver.comings = () => came;
    driver.keys = () => Promise.resolve(keys);
    const front = driver.front.bind(driver);
    let fronted = 0;
    driver.front = async () => {
      await front();
      fronted += 1;
      if (fronted === 1) {
        // Another begins to open as the page comes in front.
        came += 1;
        return;
      }
      keys = true;
    };
    const errors = await waits(on, [], (nth) => {
      if (nth === 1) {
        // The page still says that it has the focus.
        came += 1;
        keys = false;
      }
    });
    expect(errors).toEqual(Array(7).fill(null));
    expect(tabs.fronts).toBe(2);
    // One that never was a window of the persona's to go back from puts nothing in front.
    const other = session();
    let own = true;
    let looks = 0;
    other.driver.comings = () => looks;
    other.driver.keys = () => Promise.resolve(own);
    const quiet = await waits(other.session, [], (nth) => {
      if (nth === 1) {
        looks += 1;
        own = false;
        setTimeout(() => {
          own = true;
        }, 200);
      }
    });
    expect([quiet, other.tabs.fronts]).toEqual([Array(7).fill(null), 0]);
  }, 20_000);

  it('puts nothing in front of a window on its way that is never shown, and goes on after it (F282)', async () => {
    const { session: on, tabs, driver } = session();
    let came = 0;
    let until = 0;
    driver.comings = () => came;
    driver.coming = () => Date.now() < until;
    driver.keys = () => Promise.resolve(Date.now() >= until);
    const errors = await waits(on, [], (nth) => {
      if (nth === 1) {
        came += 1;
        until = Date.now() + 2000;
      }
    });
    expect([errors, tabs.fronts]).toEqual([Array(7).fill(null), 0]);
  }, 20_000);

  it('fails a step where windows begin to open each time the page is in front, and where the keys stay with one (F282)', async () => {
    for (const stays of [true, false]) {
      const { session: on, driver } = session();
      let came = 0;
      let on2 = false;
      driver.comings = () => (on2 && !stays ? (came += 1) : came);
      driver.keys = () => Promise.resolve(!(on2 && stays));
      const errors = await waits(on, [], (nth) => {
        on2 ||= nth === 1;
      });
      expect(errors.at(-1)).toContain(
        stays ? "stays in front of the flow's page" : "opened in front of the flow's page again",
      );
      expect(errors.length).toBeLessThan(4);
    }
  }, 30_000);

  it('fails a step behind a modal dialog once another window has the keys (F282)', async () => {
    const { session: on, tabs, driver } = session();
    let withheld = false;
    driver.withheld = () => Promise.resolve(withheld);
    const errors = await waits(on, [], (nth) => {
      if (nth === 1) {
        withheld = true;
        tabs.focused = false;
        tabs.frontable = false;
      } else if (nth === 3) {
        // A page's popup took them, and takes them again.
        withheld = false;
      }
    });
    expect(errors.slice(0, 4)).toEqual([null, null, null, null]);
    expect(errors.at(-1)).toContain("stays in front of the flow's page");
    expect(errors.length).toBeLessThan(6);
  }, 20_000);

  it('puts the page in front again where a window took its focus once more, three times a go at most (F282)', async () => {
    const click = async (gets: number, again?: 'fails' | 'hangs') => {
      const { driver, tabs } = scriptedDriver();
      const front = driver.front.bind(driver);
      driver.front = () => {
        tabs.frontable = tabs.fronts + 1 >= gets;
        const fronted = front();
        // Only the times more are spoilt: the third and what follows it are of either go.
        if (again === undefined || tabs.fronts <= 2) {
          return fronted;
        }
        return again === 'fails'
          ? Promise.reject(new Error('the browser did not answer'))
          : new Promise(() => undefined);
      };
      const on = new PageSession({
        driver,
        personaSeed: PERSONA_SEED,
        selftestPages: [],
        log: silentLog,
      });
      const began = Date.now();
      const run = await flow(on, [
        { action: 'goto', url: site('/a') },
        { action: 'click', selector: '#blank-ad', human: false, timeout_ms: LOOKED },
      ]);
      return { fronts: tabs.fronts, step: run.steps[1], took: Date.now() - began };
    };
    // Back once it has looked: the page is not put in front a second time.
    expect(await click(1)).toMatchObject({ fronts: 1, step: { ok: true } });
    const stays = `a tab the page opened (${site('/ad')}) stays in front of the flow's page`;
    const [second, fourth, ...nevers] = await Promise.all([
      click(2),
      click(4),
      click(Infinity),
      click(Infinity, 'fails'),
      click(Infinity, 'hangs'),
    ]);
    expect(second).toMatchObject({ step: { ok: true } });
    expect(fourth).toMatchObject({ step: { ok: true } });
    for (const never of nevers) {
      expect(never.step?.error).toBe(stays);
      // Two goes, as the persona has looked at the tab and as the step ends:
      // each puts it in front once and three times more, its looks take 1 s
      // and each time more 1 s at most.
      expect(never.fronts).toBeGreaterThanOrEqual(4);
      expect(never.fronts).toBeLessThanOrEqual(8);
      expect(never.took).toBeLessThan(9000 + LOOKED);
    }
  }, 20_000);

  it('puts no page in front any more once the flow is over (F282)', async () => {
    const { session: on, tabs, driver } = session();
    const front = driver.front.bind(driver);
    // Slow, so that the go outlives the flow.
    driver.front = async () => {
      tabs.frontable = false;
      await front();
      await new Promise((resolve) => setTimeout(resolve, 600));
    };
    // The click opens the tab and never ends.
    const click = driver.page.click.bind(driver.page);
    driver.page.click = async (...asked) => {
      await click(...asked);
      await new Promise(() => undefined);
    };
    const seed = 'b'.repeat(64);
    const look = drawEmptyTabLook(
      tempo(PERSONA_SEED),
      new SeededRandom(PERSONA_SEED, `${EMPTY_TAB_LABEL}:${seed}`),
    );
    const steps: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          // Given up on once the persona goes back, long before that go is over.
          {
            action: 'click',
            selector: '#blank-ad',
            human: false,
            timeout_ms: Math.ceil(look) + 200,
          },
        ],
        capture,
        behavior: { seed },
      },
      env,
      (event) => {
        if (event.type === 'step') {
          steps.push(event);
        }
      },
    );
    expect(steps).toHaveLength(2);
    // The next request's page, which has no focus for reasons of its own.
    tabs.focused = false;
    const fronts = tabs.fronts;
    expect(fronts).toBeGreaterThanOrEqual(1);
    expect(fronts).toBeLessThan(4);
    await new Promise((resolve) => setTimeout(resolve, 2500));
    expect(tabs.fronts).toBe(fronts);
  }, 20_000);

  it('fails the step where the browser never says that the page is in front', async () => {
    const { session: on, tabs, driver } = session();
    driver.front = () => {
      tabs.focused = false;
      return new Promise(() => undefined);
    };
    const began = Date.now();
    const run = await flow(on, [
      { action: 'goto', url: site('/a') },
      { action: 'click', selector: '#blank-ad', human: false, timeout_ms: LOOKED },
    ]);
    expect(run.steps[1]?.error).toBe(
      `a tab the page opened (${site('/ad')}) stays in front of the flow's page`,
    );
    expect(Date.now() - began).toBeLessThan(7000 + LOOKED);
  }, 20_000);

  it('fails the step whose input could not reach the flow’s page, and is closed all the same', async () => {
    const { session: on, tabs } = session();
    // A browser that keeps the tab in front, whatever is asked.
    tabs.frontable = false;
    const run = await flow(on, [
      { action: 'goto', url: site('/a') },
      { action: 'click', selector: '#blank-ad', human: false, timeout_ms: LOOKED },
      { action: 'click', selector: 'a[href="https://www.example.org/b"]', human: false },
    ]);
    expect(run.steps.map((step) => [step.action, step.ok])).toEqual([
      ['goto', true],
      ['click', false],
    ]);
    expect(run.steps[1]?.error).toBe(
      `a tab the page opened (${site('/ad')}) stays in front of the flow's page`,
    );
    expect(run.steps[1]?.opened_tabs).toEqual([site('/ad')]);
    expect(run.final.ok).toBe(false);
    expect(tabs.opened.every((tab) => tab.closed)).toBe(true);
  }, 20_000);

  it('is closed at once when no flow runs, and before the next request when the browser reported it late', async () => {
    const { session: on, tabs } = session();
    await on.navigate({ url: site('/a'), wait: { until: 'load' }, capture }, env);
    // A tab that opens while no flow runs belongs to no request.
    tabs.open(site('/late'));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(tabs.opened).toEqual([expect.objectContaining({ url: site('/late'), closed: true })]);
    // A request finds no tab of another's: one still open is closed first.
    tabs.opened.push({
      url: site('/unreported'),
      closed: false,
      tab: { url: () => site('/unreported') },
    });
    const run = await flow(on, [{ action: 'goto', url: site('/b') }]);
    expect(run.steps[0]).toMatchObject({ ok: true, opened_tabs: [] });
    expect(tabs.opened.every((tab) => tab.closed)).toBe(true);
  });
});

describe('a still visit', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-still-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const target = 'https://www.example.org/listing?page=2';
  const session = () => {
    const { driver, driven } = scriptedDriver();
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    return { session: new PageSession(parts), driven };
  };
  const navigate = async (
    on: PageSession,
    change: Partial<NavigateRequest>,
  ): Promise<{ result: PageResult; took: number }> => {
    const began = performance.now();
    const result = await on.navigate(
      {
        url: target,
        wait: { until: 'load' },
        capture: { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
        ...change,
      },
      env,
    );
    // What the engine returns is what the contract says, every time.
    expect(PageResultSchema.parse(result)).toEqual(result);
    return { result, took: performance.now() - began };
  };
  const nothing = {
    moves: 0,
    positions: 0,
    overshoots: 0,
    clicks: 0,
    notches: 0,
    keys: 0,
    typos: 0,
    wanders: 0,
    patience_ms: null,
    scroll_reached: null,
    scroll_ended_by: null,
    consent: null,
  };

  it('loads the page typed, rests for the dwell, and never opens the input', async () => {
    const { session: on, driven } = session();
    const { result, took } = await navigate(on, {
      dwell_ms: 300,
      behavior: { seed: REQUEST_SEED, mode: 'still' },
    });
    expect(driven).toEqual({ loaded: [target], input: [], opened: 0 });
    expect(result).toMatchObject({ status: 200, final_url: target, error: null });
    expect(result.dom_html).toContain('A page');
    expect(result.behavior).toEqual({
      seed: REQUEST_SEED,
      // The persona's own hand, though it never moved: the same for every request of it.
      profile_id: motorProfile(PERSONA_SEED).id,
      entry: null,
      dwell_ms: 300,
      ...nothing,
    });
    // A timer may fire a moment early; the dwell is never noticeably short.
    expect(took).toBeGreaterThanOrEqual(295);
  });

  it('draws a seed when the request names none', async () => {
    const { session: on, driven } = session();
    const { result } = await navigate(on, { behavior: { mode: 'still' } });
    expect(driven.opened).toBe(0);
    expect(driven.input).toEqual([]);
    expect(result.behavior?.seed).toMatch(/^[0-9a-f]{64}$/);
    expect(result.behavior).toMatchObject({ entry: null, dwell_ms: 0, ...nothing });
    const again = await navigate(on, { behavior: { mode: 'still' } });
    expect(again.result.behavior?.seed).not.toBe(result.behavior?.seed);
    expect(again.result.behavior?.profile_id).toBe(result.behavior?.profile_id);
    expect(driven.opened).toBe(0);
  });

  it('dwells in full past the time there was to reach the page (F626)', async () => {
    const { session: on } = session();
    const { result, took } = await navigate(on, {
      timeout_ms: 1000,
      dwell_ms: 2000,
      behavior: { seed: REQUEST_SEED, mode: 'still' },
    });
    expect(result.error).toBeNull();
    expect(result.behavior?.dwell_ms).toBe(2000);
    // A timer may fire a moment early.
    expect(took).toBeGreaterThan(1950);
    expect(took).toBeLessThan(4000);
  });

  it('reports a still visit that did not arrive, with nothing dwelled and nothing sent', async () => {
    const { session: on, driven } = session();
    const { result } = await navigate(on, {
      url: 'https://fail.example.org/',
      dwell_ms: 5000,
      behavior: { seed: REQUEST_SEED, mode: 'still' },
    });
    expect(result.error).toMatchObject({ code: 'navigation_failed' });
    expect(result.behavior).toMatchObject({ seed: REQUEST_SEED, dwell_ms: 0, ...nothing });
    expect(driven).toMatchObject({ input: [], opened: 0 });
  });

  it.each<[string, NonNullable<NavigateRequest['behavior']>, string]>([
    ['a scroll', { scroll_depth: 0.5 }, 'behavior.scroll_depth: a still visit does not scroll'],
    [
      'a patience',
      { patience_ms: 30_000 },
      'behavior.patience_ms: a still visit does not scroll, so it has no patience to spend',
    ],
    [
      'a wandering hand',
      { wander: true },
      'behavior.wander: a still visit does not move the mouse',
    ],
    [
      "the persona's own dwell",
      { dwell: 'human' },
      'behavior.dwell: a still visit dwells for the fixed dwell_ms',
    ],
    [
      'a click on a link',
      { entry: { from_url: 'https://www.example.org/', max_backs: 0 } },
      'behavior.entry: a still visit arrives by a typed navigation: it clicks no link',
    ],
  ])('refuses %s before it loads anything', async (_label, behavior, message) => {
    const { session: on, driven } = session();
    const refused = navigate(on, { behavior: { mode: 'still', ...behavior } });
    await expect(refused).rejects.toBeInstanceOf(EngineError);
    await expect(refused).rejects.toMatchObject({ code: 'invalid_request', message });
    expect(driven).toEqual({ loaded: [], input: [], opened: 0 });
  });

  it('is none where a human visit is short: the mouse comes over the page once, each time (F724)', async () => {
    const { driver } = scriptedDriver();
    const device = await driver.openInput();
    let sent = 0;
    driver.openInput = () =>
      Promise.resolve({
        ...device,
        pointerPosition: () => Promise.resolve({ x: 900, y: 500 }),
        pointerMove: () => {
          sent += 1;
          return Promise.resolve();
        },
      });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    for (const wander of [undefined, true, false]) {
      sent = 0;
      const { result } = await navigate(on, {
        dwell_ms: 300,
        behavior: {
          seed: REQUEST_SEED,
          scroll_depth: 0,
          ...(wander === undefined ? {} : { wander }),
        },
      });
      expect(result.error).toBeNull();
      expect(result.behavior, String(wander)).toMatchObject({
        ...nothing,
        moves: wander === false ? 0 : 1,
        positions: sent,
      });
      expect(sent > 0, String(wander)).toBe(wander !== false);
    }
  });

  it('leaves a human visit as it was: the hand is there, absent a mode or named', async () => {
    const { session: on, driven } = session();
    for (const mode of [undefined, 'human'] as const) {
      const { result } = await navigate(on, {
        behavior: { seed: REQUEST_SEED, wander: false, ...(mode === undefined ? {} : { mode }) },
      });
      expect(result.behavior).toMatchObject({ seed: REQUEST_SEED, entry: null, ...nothing });
    }
    // The device was opened for the first and kept for the second.
    expect(driven.opened).toBe(1);
    // And a bare load opens nothing and reports nothing.
    const { session: bare, driven: untouched } = session();
    const { result } = await navigate(bare, { dwell_ms: 50 });
    expect(result.behavior).toBeNull();
    expect(untouched).toEqual({ loaded: [target], input: [], opened: 0 });
  });
});

describe('a page that moves itself away under the hand (F192)', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-moved-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
  const visit = (url: string) => {
    const { driver, driven } = scriptedDriver();
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const going = new PageSession(parts).navigate(
      {
        url,
        wait: { until: 'load' },
        capture,
        behavior: { seed: REQUEST_SEED, scroll_depth: 0.5, wander: false },
      },
      env,
    );
    return { going, driven };
  };
  const destroyed =
    'page.evaluate: Execution context was destroyed, most likely because of a navigation';

  it('ends the hand’s work there, and the capture says where the tab went', async () => {
    const elsewhere = 'http://rules.kage.test:8088/guard/secret';
    const { going, driven } = visit(site(`/m?refreshes=${encodeURIComponent(elsewhere)}`));
    const result = await going;
    expect(PageResultSchema.parse(result)).toEqual(result);
    expect(result.final_url).toBe(elsewhere);
    // The hand stopped at its first look: it sent nothing.
    expect(driven.input).toEqual([]);
    expect(result.behavior).toMatchObject({
      seed: REQUEST_SEED,
      dwell_ms: 0,
      scroll_reached: null,
      scroll_ended_by: null,
    });
  });

  it('fails as before where the read failed for another reason, or the page did not move', async () => {
    for (const failure of ['boom', destroyed]) {
      const { going } = visit(site(`/m?readbreaks=${encodeURIComponent(failure)}`));
      const thrown: unknown = await going.then(
        () => null,
        (error: unknown) => error,
      );
      expect(thrown).toBeInstanceOf(Error);
      expect(thrown).not.toBeInstanceOf(PageMoved);
      expect((thrown as Error).message).toBe(failure);
    }
  });
});

describe('a selector of a request (F701)', () => {
  const capture = {
    dom: false,
    raw: false,
    xhr: null,
    console: false,
    screenshot: null,
    pdf: null,
  };
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-selectors-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const navigate = (on: PageSession, url: string, change: Partial<NavigateRequest>) =>
    on.navigate({ url, wait: { until: 'load' }, capture, ...change }, env);

  /** A session with a tab of its own, whose browser takes `refused` for no CSS. */
  const rig = (change: (page: DriverPage) => Partial<DriverPage> = () => ({})) => {
    const { driver } = scriptedDriver();
    const { page } = driver;
    const refused = ['//h1', 'a:visible'];
    const went: string[] = [];
    const [evaluate, goto] = [page.evaluate.bind(page), page.goto.bind(page)];
    Object.assign(page, {
      evaluate: (expression: string) => {
        const asked = /^\((\[.*?\])\)\.map.*createDocumentFragment/.exec(expression)?.[1];
        return asked === undefined
          ? evaluate(expression)
          : Promise.resolve((JSON.parse(asked) as string[]).map((text) => !refused.includes(text)));
      },
      goto: (url: string, options: Parameters<typeof goto>[1]) => {
        went.push(url);
        return goto(url, options);
      },
    });
    Object.assign(page, change(page));
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    return { on, went };
  };

  it('refuses one the browser takes for no CSS before it asks a site for anything', async () => {
    const visit = rig();
    await expect(
      navigate(visit.on, site('/a'), { wait: { until: 'load', selector: '//h1' } }),
    ).rejects.toMatchObject({
      code: 'invalid_request',
      // Kage tells such a refusal by its last words.
      message: 'wait.selector: the browser takes "//h1" for no CSS selector',
    });
    expect(visit.went).toEqual([]);
    const steps = rig();
    const actions: FlowRequest['actions'] = [
      { action: 'goto', url: site('/a') },
      { action: 'wait_for', selector: '#there' },
      { action: 'click', selector: 'a:visible' },
    ];
    await expect(
      steps.on.flow({ capture, timeout_ms: 10_000, actions }, env, () => undefined),
    ).rejects.toMatchObject({
      code: 'invalid_request',
      message: 'actions[2].selector: the browser takes "a:visible" for no CSS selector',
    });
    expect(steps.went).toEqual([]);
    const fine = rig();
    const there = await navigate(fine.on, site('/a'), {
      wait: { until: 'load', selector: '#there' },
    });
    expect(there.error).toBeNull();
    expect(fine.went).toEqual([site('/a')]);
  });

  it('asks the page itself for an element whose selector the driver cannot read', async () => {
    const visit = (there: boolean) =>
      navigate(
        rig((page) => {
          const evaluate = page.evaluate.bind(page);
          return {
            waitForSelector: () =>
              Promise.reject(new Error('Unexpected token "|" while parsing css selector "*|a".')),
            evaluate: <T>(expression: string) =>
              expression.includes('*|a') && !expression.includes('createDocumentFragment')
                ? Promise.resolve(there as T)
                : evaluate<T>(expression),
          };
        }).on,
        site('/a'),
        { wait: { until: 'load', selector: '*|a' }, timeout_ms: 1500 },
      );
    expect((await visit(true)).error).toBeNull();
    expect((await visit(false)).error?.code).toBe('timeout');
  });

  it('has the driver act by the browser’s own look where it cannot read the selector, and by no other', async () => {
    const run = async (selector: string, says: string) => {
      const asked: string[] = [];
      const act = (read: string) => {
        asked.push(read);
        return read === selector ? Promise.reject(new Error(says)) : Promise.resolve();
      };
      const events: FlowEvent[] = [];
      await rig(() => ({
        waitForSelector: () => Promise.resolve(),
        click: act,
        hover: act,
        fill: act,
        selectOption: act,
      })).on.flow(
        {
          capture,
          timeout_ms: 20_000,
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'hover', selector, human: false },
            { action: 'type', selector, text: 'a', human: false },
            { action: 'select', selector, value: '1', human: false },
            { action: 'click', selector, human: false },
          ],
        },
        env,
        (event) => events.push(event),
      );
      const errors = events.flatMap((event) => (event.type === 'step' ? [event.error] : []));
      return { asked, errors };
    };
    const unread = 'Unexpected token "|" while parsing css selector "*|a".';
    expect(await run('*|a', unread)).toEqual({
      asked: Array.from({ length: 4 }, () => ['*|a', 'browser-css=*|a']).flat(),
      errors: [null, null, null, null, null],
    });
    expect(await run('a', 'Element is not attached')).toEqual({
      asked: ['a'],
      errors: [null, 'Element is not attached'],
    });
  });
});

describe('a page the browser could not load (F102)', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-unloaded-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: true, xhr: null, console: false, screenshot: null, pdf: null };
  const session = () => {
    const { driver } = scriptedDriver();
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    return new PageSession(parts);
  };
  const navigate = (on: PageSession, url: string) =>
    on.navigate({ url, wait: { until: 'load' }, capture }, env);
  const sending = (path: string, key: string, to: string) =>
    site(`${path}?${key}=${encodeURIComponent(to)}`);

  it('is reported where the tab was sent, and the browser’s error page is no page of the site', async () => {
    const on = session();
    // A page whose script sends the tab to an address nothing answers.
    const moved = await navigate(on, sending('/p', 'moves', 'http://10.0.0.1:8091/x'));
    expect(PageResultSchema.parse(moved)).toEqual(moved);
    expect(moved).toMatchObject({
      final_url: 'http://10.0.0.1:8091/x',
      status: null,
      http_version: null,
      headers: [],
      title: null,
      dom_html: null,
      raw_body: null,
    });
    expect(moved.error).toMatchObject({ code: 'navigation_failed' });
    expect(moved.error?.message).toContain('http://10.0.0.1:8091/x');

    // A redirect the browser could not follow is a hop of the chain, and
    // the page is where it pointed.
    const start = sending('/r', 'redirect', 'http://169.254.169.254/latest/');
    const redirected = await navigate(on, start);
    expect(redirected.final_url).toBe('http://169.254.169.254/latest/');
    expect(redirected.redirects).toEqual([
      { url: start, status: 302, location: 'http://169.254.169.254/latest/' },
    ]);
    expect(redirected).toMatchObject({ status: null, dom_html: null });
    expect(redirected.error?.code).toBe('navigation_failed');

    // A chain names its addresses whole, however long.
    const long = `http://169.254.169.254/latest/?q=${'q'.repeat(9000)}`;
    const far = await navigate(on, sending('/r', 'redirect', long));
    expect(far.final_url).toBe(long);
    expect(far.redirects[0]?.location).toBe(long);

    // To an address the browser never asks for: where the redirect pointed.
    const scheme = await navigate(on, sending('/s', 'redirect', 'file:///etc/passwd'));
    expect(scheme.final_url).toBe('file:///etc/passwd');
    expect(scheme.redirects[0]?.location).toBe('file:///etc/passwd');
  });

  it('is Firefox’s error page by its document, under whatever address the tab shows (F167)', async () => {
    const on = session();
    // A meta refresh to a name the forwarder refused: Firefox keeps the
    // address in the tab and shows its error page as the document.
    const refused = 'http://m06.m1.test:8091/meta';
    const start = sending('/m', 'ffmoves', refused);
    const moved = await navigate(on, start);
    expect(PageResultSchema.parse(moved)).toEqual(moved);
    expect(moved).toMatchObject({
      final_url: refused,
      status: null,
      headers: [],
      title: null,
      dom_html: null,
      raw_body: null,
    });
    expect(moved.error).toMatchObject({ code: 'navigation_failed' });
    expect(moved.error?.message).toContain(refused);

    expect(
      errorPageTarget(`about:neterror?e=dnsNotFound&u=${encodeURIComponent(refused)}&c=UTF-8`),
    ).toBe(refused);
    expect(errorPageTarget('about:certerror?e=nssBadCert&u=')).toBeNull();
    expect(errorPageTarget('about:neterror?e=x&u=%E0%A4%A')).toBeNull();
    expect(errorPageTarget(refused)).toBeNull();
  });

  it('ends where Firefox shows its own page for an error answer, with the status it saw and nothing else (F189)', async () => {
    const on = session();
    const refused = site('/ffrefused/x');
    const started = Date.now();
    const result = await on.navigate(
      { url: refused, wait: { until: 'load' }, timeout_ms: 20_000, capture },
      env,
    );
    // At once, not at the timeout.
    expect(Date.now() - started).toBeLessThan(2_000);
    expect(PageResultSchema.parse(result)).toEqual(result);
    expect(result).toMatchObject({
      final_url: refused,
      status: 403,
      http_version: null,
      headers: [],
      title: null,
      dom_html: null,
      raw_body: null,
    });
    expect(result.error).toMatchObject({ code: 'navigation_failed' });
    expect(result.error?.message).toContain('answered with an error');

    // A flow's goto fails its step there as well.
    const events: FlowEvent[] = [];
    const flowStarted = Date.now();
    await on.flow({ actions: [{ action: 'goto', url: refused }], capture }, env, (event) =>
      events.push(event),
    );
    expect(Date.now() - flowStarted).toBeLessThan(2_000);
    const step = events.find((event) => event.type === 'step' && event.action === 'goto');
    expect(step).toMatchObject({ ok: false });
    expect(step?.type === 'step' ? step.error : null).toMatch(/^navigation_failed: /);

    // A page whose document moved on to an address that failed has its
    // own status; only the very document the error page names has one.
    const moved = await navigate(on, sending('/m', 'ffmoves', 'http://m.test:8091/x'));
    expect(moved.status).toBeNull();
  });

  it('ends at once where the page sent the tab on before its load and nothing answered there (F200)', async () => {
    const on = session();
    // A script or a form that sends the tab to an address the forwarder
    // refused: Firefox shows its own page there and fires no `load`.
    const refused = 'http://m06.m1.test:8091/secret';
    const start = sending('/s', 'ffsends', refused);
    const started = Date.now();
    const result = await on.navigate(
      { url: start, wait: { until: 'load' }, timeout_ms: 20_000, capture },
      env,
    );
    expect(Date.now() - started).toBeLessThan(2_000);
    expect(PageResultSchema.parse(result)).toEqual(result);
    expect(result).toMatchObject({
      final_url: refused,
      status: null,
      headers: [],
      title: null,
      dom_html: null,
      raw_body: null,
    });
    expect(result.error).toMatchObject({ code: 'navigation_failed' });
    expect(result.error?.message).toContain(
      `could not load ${refused}, where the page sent the tab`,
    );

    // A flow's goto fails its step there as well, and names where.
    const events: FlowEvent[] = [];
    const flowStarted = Date.now();
    await on.flow({ actions: [{ action: 'goto', url: start }], capture }, env, (event) =>
      events.push(event),
    );
    expect(Date.now() - flowStarted).toBeLessThan(2_000);
    const step = events.find((event) => event.type === 'step' && event.action === 'goto');
    expect(step).toMatchObject({ ok: false });
    expect(step?.type === 'step' ? step.error : null).toContain(
      `navigation_failed: the browser could not load ${refused}`,
    );
  });

  it('says the status of an empty error answer Chrome replaced with its own page, as its debugger heard it (F204)', async () => {
    const on = session();
    const walled = site('/chrome403/x');
    const result = await navigate(on, walled);
    expect(PageResultSchema.parse(result)).toEqual(result);
    expect(result).toMatchObject({
      final_url: walled,
      status: 403,
      headers: [],
      title: null,
      dom_html: null,
      raw_body: null,
    });
    expect(result.error).toMatchObject({ code: 'navigation_failed' });
    // Elsewhere the debugger names nothing, and no status is made up.
    const failed = await navigate(on, site('/fail/x'));
    expect(failed.status).toBeNull();
  });

  // Firefox's names for an empty error answer of the site, and the one for an
  // answer that broke off.
  it.each([
    ['NS_ERROR_NET_EMPTY_RESPONSE', 'whole'],
    ['NS_ERROR_NET_ERROR_RESPONSE', 'whole'],
    ['NS_ERROR_NET_PARTIAL_TRANSFER', 'broken off'],
  ])('takes an error answer that ended with %s for %s (F658)', async (name, as) => {
    const result = await navigate(session(), site(`/ffrefused/x?ends=${name}`));
    expect(result).toMatchObject({
      status: 403,
      dom_html: null,
      raw_body: null,
      error: { code: 'navigation_failed' },
    });
    // By these words Kage tells the one from the other.
    expect(result.error?.message.includes('broke off')).toBe(as === 'broken off');
    expect(result.headers.length > 0).toBe(as === 'broken off');
  });

  it('calls a 4xx that is a file to the browser the answer of the site, over plain http too (F704)', async () => {
    const on = session();
    const visit = (url: string) =>
      on.navigate({ url, wait: { until: 'load' }, capture: { ...capture, dom: true } }, env);
    const at = 'http://www.example.org/ffrefused/x?ends=NS_ERROR_NET_ERROR_RESPONSE&says-length';
    const result = await visit(at);
    expect(result).toMatchObject({
      final_url: at,
      status: 403,
      // Kage tells such an answer by these words.
      error: {
        code: 'navigation_failed',
        message: 'the browser saves no file that came with an error (403)',
        net_error: null,
      },
      missing: [
        { what: 'dom_html', reason: 'no_document' },
        { what: 'raw_body', reason: 'no_document' },
      ],
    });
    // One that may be empty may be a proxy's.
    const unsure = await visit(at.replace('&says-length', ''));
    expect(unsure).toMatchObject({ status: 403, missing: [] });
    expect(unsure.error?.message).not.toContain('saves no file');
  });

  it('names what was asked for of an empty error answer of the site, in either engine (F615)', async () => {
    const on = session();
    const asks = { ...capture, dom: true, raw: true };
    const visit = (url: string) =>
      on.navigate({ url, wait: { until: 'load' }, capture: asks }, env);
    for (const at of ['/chrome403/x', '/ffrefused/x']) {
      const tunnel = await visit(site(at));
      expect(PageResultSchema.parse(tunnel)).toEqual(tunnel);
      expect(tunnel, at).toMatchObject({
        status: 403,
        error: { code: 'navigation_failed' },
        dom_html: null,
        raw_body: null,
        missing: [
          { what: 'dom_html', reason: 'no_document' },
          { what: 'raw_body', reason: 'no_document' },
        ],
      });
      // Whose answer a plain one was is unknown: the navigation failed, no more.
      const open = await visit(`http://www.example.org${at}`);
      expect(open, at).toMatchObject({ status: 403, missing: [] });
    }
    expect((await visit(site('/fail/x'))).missing).toEqual([]);
  });

  it('names a redirect the browser refused to follow and told only its debugger of (F167)', async () => {
    const on = session();
    for (const target of ['file:///etc/passwd', 'data:text/html,<b>x</b>', 'javascript:alert(1)']) {
      const start = sending('/u', 'refused', target);
      const refused = await navigate(on, start);
      expect(PageResultSchema.parse(refused)).toEqual(refused);
      expect(refused.redirects).toEqual([{ url: start, status: 302, location: target }]);
      expect(refused.final_url).toBe(new URL(target).href);
      expect(refused).toMatchObject({ status: null, dom_html: null, title: null });
      expect(refused.error?.code).toBe('navigation_failed');
    }
    // A page that arrived is what it is, whatever the debugger kept before.
    const arrived = await navigate(on, site('/fine'));
    expect(arrived).toMatchObject({ final_url: site('/fine'), status: 200, redirects: [] });
  });

  it('is where a flow ended when its page moved on to an address that did not load', async () => {
    const on = session();
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: sending('/start', 'moves', 'http://192.168.1.1/admin') },
          { action: 'extract', capture },
        ],
        capture,
      },
      env,
      (event) => events.push(event),
    );
    const step = events.find((event) => event.type === 'step' && event.action === 'extract');
    const final = events.find((event) => event.type === 'final');
    expect(step?.type === 'step' ? step.capture : null).toMatchObject({
      final_url: 'http://192.168.1.1/admin',
      dom_html: null,
      status: null,
    });
    expect(final?.type === 'final' ? final.result.final_url : null).toBe(
      'http://192.168.1.1/admin',
    );
  });

  const run = async (actions: FlowRequest['actions'], pace = true) => {
    const on = session();
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions,
        capture,
        // A paced flow watches a driver's click for the page it leads to.
        ...(pace ? { behavior: { pace: { dwell_ms: 0, min_dwell_ms: 0, wander: false } } } : {}),
      },
      env,
      (event) => events.push(event),
    );
    const steps = events.flatMap((event) =>
      event.type === 'step' ? [[event.action, event.ok, event.error]] : [],
    );
    const final = events.find((event) => event.type === 'final');
    return { steps, final: final?.type === 'final' ? final : null };
  };
  const refused = 'http://10.0.0.7/internal';
  const failed = (to: string) =>
    `navigation_failed: the browser could not load ${to}: it shows its own error page`;

  it('ends a flow where a click sent the tab when the browser could not load it', async () => {
    const clicked = await run([
      { action: 'goto', url: site('/start') },
      { action: 'click', selector: `a[href="${refused}"]`, human: false },
      { action: 'extract', capture },
    ]);
    expect(clicked.steps).toEqual([
      ['goto', true, null],
      ['click', false, failed(refused)],
    ]);
    expect(clicked.final).toMatchObject({ ok: false });
    expect(clicked.final?.result).toMatchObject({
      final_url: refused,
      status: null,
      dom_html: null,
      title: null,
    });
    expect(clicked.final?.result.error?.code).toBe('navigation_failed');

    // A click no pace watched: the flow ends at the next `goto`, before it
    // goes anywhere else, with the same address.
    const unwatched = await run(
      [
        { action: 'goto', url: site('/start') },
        { action: 'click', selector: `a[href="${refused}"]`, human: false },
        { action: 'goto', url: site('/elsewhere') },
      ],
      false,
    );
    expect(unwatched.steps).toEqual([
      ['goto', true, null],
      ['click', true, null],
      ['goto', false, failed(refused)],
    ]);
    expect(unwatched.final?.result.final_url).toBe(refused);
  });

  it('ends a flow where the way back sent the tab when the page before no longer loads', async () => {
    const gone = site('/gone');
    const back = await run([
      { action: 'goto', url: gone },
      { action: 'goto', url: site('/b') },
      { action: 'back', human: false },
      { action: 'extract', capture },
    ]);
    expect(back.steps).toEqual([
      ['goto', true, null],
      ['goto', true, null],
      ['back', false, failed(gone)],
    ]);
    expect(back.final?.result).toMatchObject({ final_url: gone, status: null, dom_html: null });
  });
});

describe('the page a result describes', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-described-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
  const session = () => {
    const { driver } = scriptedDriver();
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    return new PageSession(parts);
  };

  it('is the response the tab shows, where the driver says otherwise (F178, F190)', async () => {
    const on = session();
    // Answered `304`: the driver names the kept page's status and head.
    const kept = await on.navigate(
      { url: site('/revalidated'), wait: { until: 'load' }, capture },
      env,
    );
    expect(PageResultSchema.parse(kept)).toEqual(kept);
    expect(kept).toMatchObject({
      status: 200,
      headers: [
        { name: 'content-type', value: 'text/html' },
        { name: 'etag', value: '"v1"' },
      ],
    });
    // Elsewhere the driver's own.
    const plainPage = await on.navigate({ url: site('/a'), wait: { until: 'load' }, capture }, env);
    expect(plainPage).toMatchObject({
      status: 200,
      headers: [{ name: 'content-type', value: 'text/html' }],
    });
  });

  it('is named as it is at the capture, though the page moved itself on during the rest (F201)', async () => {
    const on = session();
    const there = site('/there');
    const address = site(`/here?later=${encodeURIComponent(there)}`);
    for (const rest of [
      { dwell_ms: 600 },
      { dwell_ms: 600, behavior: { seed: REQUEST_SEED, mode: 'still' as const } },
    ]) {
      const moved = await on.navigate(
        { url: address, wait: { until: 'load' }, capture, ...rest },
        env,
      );
      expect(moved).toMatchObject({ final_url: there, title: 'Where it went', error: null });
    }
    // Without a rest the page is captured as it was looked at.
    const at = await on.navigate({ url: address, wait: { until: 'load' }, capture }, env);
    expect(at).toMatchObject({ title: 'A page' });
  });
});

describe('a page that stops answering (F103)', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-stuck-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: true, xhr: null, console: false, screenshot: null, pdf: null };
  const session = (readLimitMs: number) => {
    const { driver, tabs, driven } = scriptedDriver();
    const parts = {
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs,
    };
    return { session: new PageSession(parts), tabs, driven, driver };
  };
  const navigate = (on: PageSession, url: string, change: Partial<NavigateRequest> = {}) =>
    on.navigate({ url, wait: { until: 'load' }, capture, ...change }, env);

  // Over plain http a reset may be the proxy's word on the credentials; an
  // answer that broke off is not.
  it.each([
    ['NS_ERROR_NET_PARTIAL_TRANSFER', 'navigation_failed'],
    ['NS_ERROR_NET_RESET', 'proxy_failed'],
  ])(
    'calls a load that ended with %s after the proxy’s challenge %s (F646)',
    async (name, code) => {
      const { session: on } = session(300);
      const { error, status } = await navigate(on, site(`/asked-again?ends=${name}`));
      expect({ code: error?.code, status }).toEqual({ code, status: null });
    },
  );

  it('ends a navigation whose page never answers a read with a typed error within the bound, and serves the next in a fresh tab', async () => {
    const { session: on, tabs } = session(300);
    const began = Date.now();
    const stuck = await navigate(on, site('/stuck'), {
      behavior: { seed: REQUEST_SEED, mode: 'still' },
      dwell_ms: 200,
    });
    const took = Date.now() - began;
    // One read waits out the limit; every later read of the page fails at
    // once: the request is answered well within its own bound.
    expect(took).toBeLessThan(3000);
    expect(PageResultSchema.parse(stuck)).toEqual(stuck);
    expect(stuck.error).toMatchObject({ code: 'timeout' });
    expect(stuck.error?.message).toContain('did not answer a read within 300 ms');
    expect(stuck).toMatchObject({ dom_html: null, title: null, raw_body: null });

    // The page that does not answer is given up: the next request, even one
    // that names the tab, gets a fresh one and is served.
    const next = await navigate(on, site('/after'), { tab: 'job-1' });
    expect(tabs.fresh).toBe(1);
    expect(next.error).toBeNull();
    expect(next.dom_html).toContain('A page');
  });

  it('tells the read of a document when nobody waits for it any more, and how much is asked for', async () => {
    const { driver } = scriptedDriver();
    const asked: { maxBytes: number; signal: AbortSignal | undefined }[] = [];
    Object.assign(driver.page, {
      content: (maxBytes: number, signal?: AbortSignal) => {
        asked.push({ maxBytes, signal });
        return new Promise<never>(() => undefined);
      },
    });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 200,
    });
    const stuck = await navigate(on, site('/first'), { max_body_bytes: 5000 });
    expect(stuck.dom_html).toBeNull();
    expect(asked.map(({ maxBytes }) => maxBytes)).toEqual([5000]);
    expect(asked[0]?.signal?.aborted).toBe(true);
  });

  it('books a page that stops answering after it sent the tab to a file to no file’s site (the third review of #119)', async () => {
    const { session: on } = session(300);
    const url = site('/stuck?downloading=after');
    const stuck = await navigate(on, url, { wait: { until: 'load', extra_ms: 100 } });
    expect(stuck).toMatchObject({ error: { code: 'timeout' }, unanswered_url: null });
  });

  it('keeps a slow screenshot, and answers one the page never paints with a typed error and no artifact', async () => {
    const { driver, tabs } = scriptedDriver();
    const artifacts: OperationEnv = {
      artifacts: new ArtifactWriter(await mkdtemp(path.join(tmpdir(), 'kage-shots-'))),
      defaultArtifactPrefix: 'sidecar/test',
    };
    let paint: 'slow' | 'never' = 'slow';
    const shotIn = (ms: number) =>
      new Promise<{ data: Buffer; sideEffects: never[]; format: 'png' }>((resolve) => {
        setTimeout(() => {
          resolve({ data: Buffer.from('png'), sideEffects: [], format: 'png' });
        }, ms);
      });
    Object.assign(driver, {
      screenshot: () => (paint === 'slow' ? shotIn(300) : new Promise<never>(() => undefined)),
      pdf: () => new Promise<never>(() => undefined),
    });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 200,
    });
    const shooting = (pdf: boolean) => ({
      ...capture,
      screenshot: { full_page: true, format: 'png' as const },
      pdf: pdf ? {} : null,
    });

    // Longer than a read, shorter than two: a long page painted, and kept.
    const slow = await on.navigate(
      { url: site('/long'), wait: { until: 'load' }, capture: shooting(false) },
      artifacts,
    );
    expect(slow.error).toBeNull();
    expect(slow.screenshot).not.toBeNull();
    expect(slow.dom_html).toContain('A page');

    // Never painted: no artifact, the page is one that does not answer, and
    // the request is answered typed, not thrown (F103).
    paint = 'never';
    const began = Date.now();
    const unpainted = await on.navigate(
      { url: site('/painted'), wait: { until: 'load' }, capture: shooting(false) },
      artifacts,
    );
    expect(Date.now() - began).toBeLessThan(3000);
    expect(PageResultSchema.parse(unpainted)).toEqual(unpainted);
    expect(unpainted.error).toMatchObject({ code: 'timeout' });
    expect(unpainted).toMatchObject({ screenshot: null, dom_html: null, raw_body: null });

    // A PDF the page never prints, the same; the next request is served.
    paint = 'slow';
    Object.assign(driver, {
      screenshot: () => shotIn(0),
    });
    const unprinted = await on.navigate(
      { url: site('/printed'), wait: { until: 'load' }, capture: shooting(true) },
      artifacts,
    );
    expect(unprinted.error).toMatchObject({ code: 'timeout' });
    expect(unprinted).toMatchObject({ pdf: null, dom_html: null });
    const next = await on.navigate({ url: site('/after'), wait: { until: 'load' }, capture }, env);
    expect(next.error).toBeNull();
    // Every request that names no tab began in a fresh one but the first.
    expect(tabs.fresh).toBe(3);
  });

  it('gives no document where it could not be read, and says so (F633)', async () => {
    const { driver } = scriptedDriver();
    driver.page.content = () => Promise.reject(new Error('Execution context was destroyed'));
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const page = await navigate(new PageSession(parts), site('/a'));
    expect(page).toMatchObject({
      error: null,
      dom_html: null,
      missing: [{ what: 'dom_html', reason: 'unreadable' }],
    });
  });

  it('says of a flow that has no page that there is no document (F633)', async () => {
    const asks = { ...capture, dom: true, raw: true };
    for (const actions of [
      [{ action: 'goto', url: site('/saves-file') }],
      [{ action: 'extract', capture: asks }],
    ] satisfies FlowRequest['actions'][]) {
      const { driver } = scriptedDriver();
      const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
      const events: FlowEvent[] = [];
      await new PageSession(parts).flow({ actions, capture: asks }, env, (event) => {
        events.push(event);
      });
      const final = events.flatMap((event) => (event.type === 'final' ? [event.result] : []))[0];
      expect(final, actions[0]?.action).toMatchObject({
        error: null,
        dom_html: null,
        raw_body: null,
        missing: [
          { what: 'dom_html', reason: 'no_document' },
          { what: 'raw_body', reason: 'no_document' },
        ],
      });
    }
  });

  it('says of a body left out that it was, however long the picture took after it (F464)', async () => {
    const { driver } = scriptedDriver();
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 200,
    });
    const artifacts: OperationEnv = {
      artifacts: new ArtifactWriter(await mkdtemp(path.join(tmpdir(), 'kage-late-'))),
      defaultArtifactPrefix: 'sidecar/test',
    };
    // Longer than a body is waited for, and within a picture's own time.
    const screenshot = async () => {
      await new Promise((resolve) => setTimeout(resolve, 300));
      return { data: Buffer.from('png'), sideEffects: [], format: 'png' as const };
    };
    const missing = async (boundedBody: SessionDriver['boundedBody']) => {
      Object.assign(driver, { screenshot, boundedBody });
      const options = { ...capture, raw: true, screenshot: { full_page: false, format: 'png' } };
      const request = { url: site('/a'), wait: { until: 'load' }, capture: options } as const;
      const page = await on.navigate(request as NavigateRequest, artifacts);
      expect(page.screenshot).not.toBeNull();
      return page.missing;
    };
    expect(await missing(() => Promise.resolve(null))).toEqual([
      { what: 'raw_body', reason: 'not_kept' },
    ]);
    // One that does not come at all is late.
    expect(await missing(() => new Promise(() => undefined))).toEqual([
      { what: 'raw_body', reason: 'timeout' },
    ]);
  });

  it('keeps a page whose picture and print cannot be written, and says so (F673)', async () => {
    const { driver } = scriptedDriver();
    // A plain file where the volume would be.
    const root = path.join(await mkdtemp(path.join(tmpdir(), 'kage-unwritten-')), 'volume');
    await writeFile(root, '');
    Object.assign(driver, {
      screenshot: () =>
        Promise.resolve({ data: Buffer.from('png'), sideEffects: ['resize'], format: 'png' }),
      pdf: () =>
        Promise.resolve({ data: Buffer.from('%PDF'), sideEffects: ['beforeprint', 'afterprint'] }),
    });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 200,
    });
    const page = await on.navigate(
      {
        url: site('/unwritten'),
        wait: { until: 'load' },
        capture: { ...capture, screenshot: { full_page: true, format: 'png' }, pdf: {} },
      },
      { artifacts: new ArtifactWriter(root), defaultArtifactPrefix: 'sidecar/test' },
    );
    expect(PageResultSchema.parse(page)).toEqual(page);
    expect(page).toMatchObject({
      error: null,
      screenshot: null,
      pdf: null,
      side_effects: ['resize', 'beforeprint', 'afterprint'],
      // Without the place on the disk.
      capture_notes: [
        { capture: 'screenshot', kind: 'not_taken', message: 'the file could not be written' },
        { capture: 'pdf', kind: 'not_taken', message: 'the file could not be written' },
      ],
      missing: [
        { what: 'screenshot', reason: 'not_kept' },
        { what: 'pdf', reason: 'not_kept' },
      ],
    });
    expect(page.dom_html).toContain('A page');
  });

  it('keeps a page whose picture the browser cannot draw, and says so (F333)', async () => {
    const { driver } = scriptedDriver();
    const artifacts: OperationEnv = {
      artifacts: new ArtifactWriter(await mkdtemp(path.join(tmpdir(), 'kage-shots-'))),
      defaultArtifactPrefix: 'sidecar/test',
    };
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 200,
    });
    const shoots = (screenshot: () => Promise<unknown>) => {
      Object.assign(driver, { screenshot });
      return on.navigate(
        {
          url: site('/tall'),
          wait: { until: 'load' },
          capture: { ...capture, screenshot: { full_page: true, format: 'png' } },
        },
        artifacts,
      );
    };

    const missing = await shoots(() => Promise.reject(new ScreenshotUnavailable('too large')));
    expect(PageResultSchema.parse(missing)).toEqual(missing);
    expect(missing).toMatchObject({ error: null, screenshot: null });
    expect(missing.dom_html).toContain('A page');
    expect(missing.capture_notes).toEqual([
      { capture: 'screenshot', kind: 'not_taken', message: 'too large' },
    ]);
    // The list of what is not there names it as well (F266), and no part that is cut.
    expect(missing.missing).toEqual([{ what: 'screenshot', reason: 'unreadable' }]);

    // An empty file is none, whatever the browser says of it (F578).
    const empty = await shoots(() =>
      Promise.resolve({ data: Buffer.alloc(0), sideEffects: ['resize'], format: 'webp' }),
    );
    expect(empty).toMatchObject({ error: null, screenshot: null, side_effects: ['resize'] });
    expect(empty.capture_notes).toEqual([
      {
        capture: 'screenshot',
        kind: 'not_taken',
        message: 'the browser gave an empty picture of the page',
      },
    ]);
    expect(empty.missing).toEqual([{ what: 'screenshot', reason: 'unreadable' }]);
    Object.assign(driver, {
      pdf: () => Promise.resolve({ data: Buffer.alloc(0), sideEffects: [] }),
    });
    const blank = await on.navigate(
      { url: site('/blank'), wait: { until: 'load' }, capture: { ...capture, pdf: {} } },
      artifacts,
    );
    expect(blank).toMatchObject({ error: null, pdf: null });
    expect(blank.capture_notes).toMatchObject([{ capture: 'pdf', kind: 'not_taken' }]);
    expect(blank.missing).toMatchObject([{ what: 'pdf' }]);

    const cut = await shoots(() =>
      Promise.resolve({ data: Buffer.from('png'), sideEffects: [], format: 'png', cut: 'the top' }),
    );
    expect(cut.screenshot).not.toBeNull();
    expect(cut.capture_notes).toEqual([{ capture: 'screenshot', kind: 'cut', message: 'the top' }]);
    expect(cut.missing).toEqual([]);

    Object.assign(driver, {
      pdf: () =>
        Promise.resolve({ data: Buffer.from('%PDF-'), sideEffects: [], ignored: 'letter' }),
    });
    const printed = await on.navigate(
      { url: site('/printed'), wait: { until: 'load' }, capture: { ...capture, pdf: {} } },
      artifacts,
    );
    expect(printed.pdf).not.toBeNull();
    expect(printed.capture_notes).toEqual([
      { capture: 'pdf', kind: 'options_ignored', message: 'letter' },
    ]);

    // Any other failure of the driver is not taken for that one.
    await expect(shoots(() => Promise.reject(new Error('the browser is gone')))).rejects.toThrow(
      'the browser is gone',
    );
  });

  it('ends at once what waits for a renderer that crashed', async () => {
    const { session: on, tabs } = session(60_000);
    const began = Date.now();
    const crashed = await navigate(on, site('/crash'), {
      behavior: { seed: REQUEST_SEED, mode: 'still' },
      dwell_ms: 200,
    });
    // Not the read limit of a minute: the crash cut the reads.
    expect(Date.now() - began).toBeLessThan(5000);
    expect(crashed.error).toMatchObject({ code: 'navigation_failed' });
    expect(crashed.error?.message).toContain('crashed');
    expect(crashed.dom_html).toBeNull();
    const next = await navigate(on, site('/after'));
    expect(tabs.fresh).toBe(1);
    expect(next.error).toBeNull();
  });

  it.each([
    ['the tab alone went', null, /^tab_closed: /],
    // As Firefox does whose only tab a page closed.
    ['the browser quit after its tab', 60, /^tab_closed: /],
    ['the browser went with its tab', 0, /^browser_ended: /],
  ])(
    'ends a flow with why its page was gone, where %s (F336)',
    async (_what, browserAfter, says) => {
      const run = async (after: readonly FlowRequest['actions'][number][]) => {
        const { session: on, tabs } = session(1000);
        tabs.bare = true;
        const actions = [{ action: 'goto', url: site('/a') } as const, ...after];
        const events: FlowEvent[] = [];
        await on.flow({ actions, capture }, env, (event) => {
          events.push(event);
          if (event.type === 'step' && event.index === 0) {
            tabs.reports('close', undefined);
            if (browserAfter !== null) {
              setTimeout(() => {
                tabs.ended = true;
              }, browserAfter);
            }
          }
        });
        return events;
      };
      // In a wait, which said that no element came within its time.
      const cut = await run([{ action: 'wait_for', selector: '#next', timeout_ms: 100 }]);
      expect(cut).toMatchObject([
        { ok: true },
        { ok: false, error: expect.stringMatching(says) as string },
        {
          type: 'final',
          ok: false,
          result: {
            dom_html: null,
            error: { code: 'aborted', message: expect.stringMatching(says) as string },
          },
        },
      ]);
      // After every step succeeded, only the last page can say so.
      expect(await run([])).toMatchObject([
        { ok: true, error: null },
        {
          ok: true,
          result: { error: { code: 'aborted', message: expect.stringMatching(says) as string } },
        },
      ]);
    },
  );

  // A sidecar that is told to stop closes its browsers, and Docker kills it
  // while anything still waits.
  it.each([
    ['for a time', { action: 'wait_for', ms: 4000 }],
    ['for an address', { action: 'wait_for', url: '**/never', timeout_ms: 4000 }],
  ] as const)(
    'ends a flow that waits %s as soon as its browser ended (F624)',
    async (_what, wait) => {
      const { session: on, tabs } = session(1000);
      tabs.bare = true;
      const events: FlowEvent[] = [];
      const actions = [{ action: 'goto', url: site('/a') }, wait] as const;
      let ended = Number.POSITIVE_INFINITY;
      await on.flow({ actions: [...actions], capture }, env, (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          setTimeout(() => {
            ended = Date.now();
            tabs.ended = true;
            tabs.reports('close', undefined);
          }, 100);
        }
      });
      expect(Date.now() - ended).toBeLessThan(2000);
      const error = expect.stringMatching(/^browser_ended: /) as string;
      expect(events).toMatchObject([
        { ok: true },
        { ok: false, error },
        { type: 'final', ok: false, result: { error: { code: 'aborted', message: error } } },
      ]);
    },
  );

  it.each([
    ['its extra wait', { wait: { until: 'load' as const, extra_ms: 4000 } }],
    ['its dwell', { dwell_ms: 4000, behavior: { seed: REQUEST_SEED, mode: 'still' as const } }],
  ])('ends a visit in %s as soon as its browser ended (F624)', async (_what, asked) => {
    const { session: on, tabs } = session(1000);
    tabs.bare = true;
    let ended = Number.POSITIVE_INFINITY;
    setTimeout(() => {
      ended = Date.now();
      tabs.ended = true;
      tabs.reports('close', undefined);
    }, 500);
    const { error } = await navigate(on, site('/a'), asked);
    expect(Date.now() - ended).toBeLessThan(2000);
    expect(error).toMatchObject({ code: 'aborted' });
  });

  // The hand lies still for the whole dwell, and nothing else looks at the page.
  it.each([
    [
      'paced flow',
      async (on: PageSession) => {
        const events: FlowEvent[] = [];
        const pace = { min_dwell_ms: 3500, wander: false };
        await on.flow(
          {
            actions: [{ action: 'goto', url: site('/a') }],
            capture,
            behavior: { seed: REQUEST_SEED, pace },
            // 4 s of it are kept for the last capture, and no dwell is longer
            // than the rest.
            timeout_ms: 7800,
          },
          env,
          (event) => events.push(event),
        );
        expect(events).toMatchObject([{ action: 'goto', ok: true }, { type: 'final' }]);
        const final = events.at(-1);
        return final?.type === 'final' ? final.result.error : null;
      },
    ],
    [
      'visit',
      async (on: PageSession) => {
        const behavior = { seed: REQUEST_SEED, wander: false };
        return (await navigate(on, site('/a'), { dwell_ms: 3500, behavior })).error;
      },
    ],
  ])('ends a %s whose hand rests as soon as its browser ended (F647)', async (_what, run) => {
    const { session: on, tabs } = session(1000);
    tabs.bare = true;
    let ended = Number.POSITIVE_INFINITY;
    setTimeout(() => {
      ended = Date.now();
      tabs.ended = true;
      tabs.reports('close', undefined);
    }, 500);
    const error = await run(on);
    expect(ended, 'it was over before its browser ended').toBeLessThanOrEqual(Date.now());
    expect(Date.now() - ended).toBeLessThan(1500);
    expect(error).toMatchObject({ code: 'aborted' });
  });

  it('knows a browser that ended though nobody heard its tab close (F336)', async () => {
    // As its tab opened, before the session listened to it.
    const { session: on, tabs } = session(1000);
    tabs.bare = true;
    tabs.ended = true;
    const events: FlowEvent[] = [];
    const actions = [{ action: 'wait_for', selector: '#next', timeout_ms: 20 }] as const;
    await on.flow({ actions: [...actions], capture }, env, (event) => events.push(event));
    expect(events[0]).toMatchObject({
      ok: false,
      error: expect.stringMatching(/^browser_ended: /) as string,
    });
  });

  it('ends a flow whose renderer crashed with that, not with the time its step had (F336)', async () => {
    const { session: on, tabs } = session(1000);
    tabs.bare = true;
    const crashed = 'the renderer of the page crashed: the page could not be read';
    const events: FlowEvent[] = [];
    const actions = [
      { action: 'goto', url: site('/a') },
      { action: 'wait_for', selector: '#next', timeout_ms: 20 },
    ] as const;
    await on.flow({ actions: [...actions], capture }, env, (event) => {
      events.push(event);
      if (event.type === 'step' && event.index === 0) {
        tabs.reports('crash', undefined);
      }
    });
    expect(events).toMatchObject([
      { ok: true },
      { ok: false, error: crashed },
      { ok: false, result: { error: { code: 'navigation_failed', message: crashed } } },
    ]);
  });

  it('ends a flow on a page that stopped answering with the step that met it', async () => {
    const { session: on } = session(200);
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/stuck') },
          { action: 'assert', selector: 'p' },
          { action: 'extract', capture },
        ],
        capture,
      },
      env,
      (event) => events.push(event),
    );
    const steps = events.filter((event) => event.type === 'step');
    expect(steps.map((step) => [step.action, step.ok])).toEqual([
      ['goto', true],
      ['assert', false],
    ]);
    const final = events.find((event) => event.type === 'final');
    expect(final?.type === 'final' ? final.ok : null).toBe(false);
    expect(final?.type === 'final' ? final.result.error?.code : null).toBe('timeout');
    expect(final?.type === 'final' ? final.result.error?.message : null).toContain(
      'renderer is stuck',
    );
  });

  // QA round four, flow-01: Chrome answers no read of a tab between two
  // documents until the next one comes.
  // A step that ran out of time names the time it had: its own less what
  // passed on the clock before it began, which is a millisecond now and then
  // on any machine. So no test here says the number.
  const flowOn = async (on: PageSession, actions: FlowRequest['actions'], timeoutMs?: number) => {
    const events: FlowEvent[] = [];
    await on.flow(
      { actions, capture, ...(timeoutMs === undefined ? {} : { timeout_ms: timeoutMs }) },
      env,
      (event) => events.push(event),
    );
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    return { steps, final };
  };

  it('lets a step its flow gave up on read nothing of the tab the next request was given (F252)', async () => {
    const { session: on, tabs } = session(10_000);
    // The extract's first look at the page takes 2.5 s: its step gives up
    // after 100 ms and the grace, and the flow returns while it still runs.
    const run = await flowOn(on, [
      { action: 'goto', url: site('/a?holds=2500') },
      { action: 'extract', capture: { ...capture, links: true }, timeout_ms: 100 },
    ]);
    expect(run.steps[1]?.error).toMatch(/^extract did not finish within \d+ ms$/);
    // The next request's fresh tab cuts that look short (F103), and the
    // extract goes on at once, while the next request runs: what it reads
    // from then on is counted from before that request.
    const before = tabs.reads.length;
    const next = await navigate(on, site('/b'));
    expect(next.error).toBeNull();
    expect(tabs.fresh).toBe(1);
    await sleep(200);
    // The next request asks for no links: a look at them in the fresh tab
    // is the given-up extract's, which reads nothing of it.
    const links = tabs.reads
      .slice(before)
      .filter((read) => read.tab === 1 && read.what.includes('furniture'));
    expect(links).toEqual([]);
    // And it changed nothing of the request after it: the tab is its own.
    const after = await navigate(on, site('/c'));
    expect(after.error).toBeNull();
    expect(after.final_url).toBe(site('/c'));
  }, 15_000);

  it('lets a step whose time ran out read nothing more of the page, though no request took the tab since (the review of #116)', async () => {
    const { session: on, tabs } = session(10_000);
    // The extract's first look at the page takes 3 s: its step gives up
    // after 100 ms, the grace and the wait for it to stop (1.35 s), and
    // the flow ends with its capture of the page while that look runs.
    const run = await flowOn(on, [
      { action: 'goto', url: site('/a?holds=3000') },
      { action: 'extract', capture: { ...capture, links: true }, timeout_ms: 100 },
    ]);
    expect(run.steps[1]?.error).toMatch(/^extract did not finish within \d+ ms$/);
    // No request took the tab since: only the step's revoked grant says
    // its work is over. Its look comes back meanwhile.
    await sleep(2200);
    // The flow asks for no links: a look at them is the given-up step's.
    expect(tabs.reads.filter((read) => read.what.includes('furniture'))).toEqual([]);
  }, 15_000);

  it('puts nothing of the tab it leaves in the next request’s document, which that tab still reports while the fresh one opens (the second review of #116)', async () => {
    const { driver, tabs } = scriptedDriver();
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    const xhr = { content_types: ['application/json'], max_bytes: 1000 };
    const before = await navigate(on, site('/a'), { capture: { ...capture, xhr } });
    expect(before.error).toBeNull();
    // The page before navigates and fetches on while the next request's
    // tab opens.
    const open = driver.freshPage.bind(driver);
    Object.assign(driver, {
      freshPage: async () => {
        tabs.sendOn(site('/secret'));
        tabs.fetches(site('/api/secret'), 1);
        await sleep(20);
        await open();
      },
    });
    const events: FlowEvent[] = [];
    // A flow that reads its tab before it goes anywhere.
    await on.flow(
      { actions: [{ action: 'wait_for', ms: 10 }], capture: { ...capture, xhr } },
      env,
      (event) => events.push(event),
    );
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    expect(final?.ok).toBe(true);
    expect(final?.result).toMatchObject({ status: null, final_url: 'about:blank' });
    expect(final?.result.xhr ?? []).toEqual([]);
    expect(JSON.stringify(final?.result)).not.toContain('secret');
  });

  it.each([
    ['back', { action: 'back', human: false, timeout_ms: 100 }, 'entryBefore'],
    ['click', { action: 'click', selector: 'a', human: false, timeout_ms: 100 }, 'waitForSelector'],
  ] as const)(
    'asks the driver for nothing of a `%s` given up on before the driver was asked (the second review of #116)',
    async (_name, action, waits) => {
      const { driver } = scriptedDriver();
      const on = new PageSession({
        driver,
        personaSeed: PERSONA_SEED,
        selftestPages: [],
        log: silentLog,
      });
      const asked: string[] = [];
      let over = false;
      Object.assign(driver.page, {
        // The step's grace ends after 1.35 s, while this still waits.
        [waits]: () =>
          sleep(2500).then(() => {
            over = true;
            return site('/a');
          }),
        goBack: () => {
          asked.push('back');
          return Promise.resolve(null);
        },
        click: () => {
          asked.push('click');
          return Promise.resolve();
        },
      });
      const run = await flowOn(on, [
        { action: 'goto', url: site('/a') },
        { action: 'goto', url: site('/b') },
        action,
      ]);
      expect(run.steps[2]?.error).toMatch(/did not finish within \d+ ms/);
      await sleep(1500);
      expect(over).toBe(true);
      expect(asked).toEqual([]);
    },
    15_000,
  );

  it('keeps the flow’s page in front of a tab opened by what a finished step left running (the second review of #116)', async () => {
    const { driver, tabs } = scriptedDriver();
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    let openedAt = 0;
    let frontedAt = 0;
    const front = driver.front.bind(driver);
    Object.assign(driver, {
      front: () => {
        frontedAt ||= Date.now();
        return front();
      },
    });
    Object.assign(driver.page, {
      click: () => {
        // The driver reports the tab from a timer of the click's own call.
        setTimeout(() => {
          openedAt = Date.now();
          tabs.open(site('/ad'));
        }, 100);
        return Promise.resolve();
      },
    });
    const run = await flowOn(on, [
      { action: 'goto', url: site('/a') },
      { action: 'click', selector: 'a', human: false },
      { action: 'wait_for', ms: 4000 },
    ]);
    expect(run.final?.ok).toBe(true);
    expect(openedAt).toBeGreaterThan(0);
    // Once the persona has looked at it, not when the wait is over.
    expect(frontedAt - openedAt).toBeLessThan(HUMAN_BOUNDS.emptyTabMs[1] + 500);
  }, 15_000);

  it('takes no answer of no page for a goto given up on while it waited for that answer (the second review of #116)', async () => {
    const { driver, tabs } = scriptedDriver();
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    const events: FlowEvent[] = [];
    const givenUp = () => events.some((event) => event.type === 'step' && event.index === 1);
    let answered = false;
    Object.assign(driver, {
      // The browser settles until the flow gave the step up; a fetch of
      // the page keeps the flow's final page waiting past the answer.
      settleAfterFailure: async () => {
        tabs.fetches(site('/api/slow'), 2000);
        while (!givenUp()) {
          await sleep(5);
        }
      },
      // The answer is heard only once the flow gave the step up, by the
      // step's own look, which comes before the final page's.
      unshownAnswer: () => {
        if (!givenUp() || answered) {
          return null;
        }
        answered = true;
        return { status: 304, headers: [] };
      },
    });
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'goto', url: site('/brokenoff'), timeout_ms: 100 },
        ],
        capture: { ...capture, xhr: { content_types: ['application/json'], max_bytes: 1000 } },
      },
      env,
      (event) => events.push(event),
    );
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    expect(givenUp()).toBe(true);
    expect(answered).toBe(true);
    // The tab is still on the page before, and that is the flow's page.
    expect(final?.result.status).not.toBe(304);
    expect(final?.result.url).toBe(site('/a'));
  }, 15_000);

  it('loses no other part of a flow’s final page to a PDF the browser could not print, and fails a step that asks for one (the second review of #116)', async () => {
    const { driver } = scriptedDriver();
    // The flow's step was refused before its keys; its final page's print
    // reached the browser, which wrote no file.
    let asked = 0;
    const waits: (number | undefined)[] = [];
    Object.assign(driver, {
      pdf: (_options: object, imagesMs?: number) => {
        asked += 1;
        waits.push(imagesMs);
        return Promise.reject(
          asked === 1
            ? // What a page holds up itself fails a step too (F345).
              new PrintUnavailable('the print before it is still running', false, true)
            : new PrintUnavailable('no file came', asked === 2),
        );
      },
    });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    const wanted = { ...capture, pdf: {} };
    const events: FlowEvent[] = [];
    await on.flow(
      {
        timeout_ms: 20_000,
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'pdf', options: {} },
        ],
        capture: wanted,
      },
      env,
      (event) => events.push(event),
    );
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    expect(steps.map((step) => step.error)).toEqual([null, 'the print before it is still running']);
    expect(final?.result).toMatchObject({
      status: 200,
      final_url: site('/a'),
      pdf: null,
      // The page may have seen the print all the same (the third review).
      side_effects: ['beforeprint', 'afterprint'],
      // The result says what it lacks and why, not only the log (F266).
      missing: [{ what: 'pdf', reason: 'print_unavailable' }],
      capture_notes: [{ capture: 'pdf', kind: 'not_taken', message: 'no file came' }],
    });
    expect(final?.result.dom_html).toContain('A page');
    // No print of a flow waits for its images past what its caller waits (F345).
    expect(waits).toHaveLength(2);
    for (const wait of waits) {
      expect(wait).toBeGreaterThan(0);
      expect(wait).toBeLessThanOrEqual(24_000);
    }
    // A navigation of its own is asked for again by its caller, whole.
    await expect(navigate(on, site('/b'), { capture: wanted })).rejects.toBeInstanceOf(
      PrintUnavailable,
    );
    // Not where the page itself holds its print up: no other try does
    // better, and the page is kept (F345).
    Object.assign(driver, {
      pdf: (_options: object, imagesMs?: number) => {
        waits.push(imagesMs);
        return Promise.reject(new PrintUnavailable('its image did not come', true, true));
      },
    });
    expect(await navigate(on, site('/b'), { capture: wanted, timeout_ms: 5_000 })).toMatchObject({
      status: 200,
      error: null,
      pdf: null,
      side_effects: ['beforeprint', 'afterprint'],
      capture_notes: [{ capture: 'pdf', kind: 'not_taken', message: 'its image did not come' }],
      missing: [{ what: 'pdf', reason: 'print_unavailable' }],
    });
    // Nor past what the server waits for a navigation (F356).
    const last = waits.at(-1);
    expect(last).toBeGreaterThan(0);
    expect(last).toBeLessThanOrEqual(5_000 + NAVIGATION_IMAGES_MS);
    // The server counts from the request on, a tab that is slow to open included.
    const opens = driver.freshPage.bind(driver);
    driver.freshPage = async () => {
      await sleep(400);
      await opens();
    };
    await navigate(on, site('/c'), { capture: wanted, timeout_ms: 5_000 });
    expect(waits.at(-1)).toBeLessThanOrEqual(5_000 + NAVIGATION_IMAGES_MS - 390);
  });

  it('says that a file answered where Firefox went on to it by itself, and ends every request’s files (F225)', async () => {
    const { driver } = scriptedDriver();
    const calls: string[] = [];
    Object.assign(driver, {
      downloads: {
        begin: (most: number) => calls.push(`begin ${most}`),
        read: ({ address }: { address: string }) => {
          calls.push(`read ${address}`);
          return Promise.resolve({ data: Buffer.from('file'), bytes: 4, name: 'a.bin' });
        },
        end: () => {
          calls.push('end');
          return Promise.resolve();
        },
      },
    });
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const on = new PageSession(parts);
    const at = site('/upgraded-file?x');
    const result = await navigate(on, at, { max_body_bytes: 1000 });
    expect(result).toMatchObject({
      error: { code: 'aborted' },
      final_url: `${at}&https`,
      status: null,
      dom_html: null,
      raw_body: { data: 'file', truncated: false },
      download: { file_name: 'a.bin' },
      missing: [{ what: 'dom_html', reason: 'no_document' }],
      unanswered_url: null,
    });
    expect(result.redirects.map((hop) => hop.status)).toEqual([307]);
    expect(calls).toEqual(['begin 1000', `read ${at}&https`, 'end']);
    // What is taken of a file is apart from what is taken of a document, which Kage judges
    // whole though its caller keeps less.
    calls.length = 0;
    const apart = { max_body_bytes: 1000, max_file_bytes: 3 };
    const cut = await navigate(on, at, apart);
    expect(cut.raw_body).toMatchObject({ data: 'fil', bytes: 4, truncated: true });
    expect(calls[0]).toBe('begin 3');
    const page = await navigate(on, site('/a'), apart);
    expect(page.dom_truncated).toBe(false);
    expect(page.dom_html?.length).toBeGreaterThan(3);
    // One that fails, and a flow, leave no file either.
    calls.length = 0;
    await navigate(on, site('/ffrefused'));
    await on.flow(
      { actions: [{ action: 'goto', url: site('/a') }], capture },
      env,
      () => undefined,
    );
    expect(calls.filter((call) => call === 'end')).toHaveLength(2);
  });

  it('waits for nothing more of a file that broke off (F389)', async () => {
    const { driver } = scriptedDriver();
    const asked: string[] = [];
    Object.assign(driver, {
      // Told only once the whole answer is there, which it never is.
      protocolOf: () => {
        asked.push('protocol');
        return new Promise<never>(() => undefined);
      },
      downloads: {
        begin: () => undefined,
        read: () => Promise.resolve({ data: null, why: 'failed', name: 'a.bin' }),
        end: () => Promise.resolve(),
      },
    });
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const began = Date.now();
    const result = await navigate(new PageSession(parts), site('/b?stays=file'), {
      timeout_ms: 60_000,
    });
    // Not the read limit's 10 s.
    expect(Date.now() - began).toBeLessThan(READ_LIMIT_MS / 2);
    expect(asked).toEqual(['protocol']);
    expect(result).toMatchObject({ error: { code: 'navigation_failed' }, http_version: null });
  });

  it('asks the driver for no print of the tab the next request was given, for a capture its flow gave up on (F252)', async () => {
    const { driver, tabs } = scriptedDriver();
    const first = driver.page;
    // For each picture or print asked of the driver: whether the tab it
    // has open then is the flow's own.
    const asked: { readonly what: string; readonly own: boolean }[] = [];
    Object.assign(driver, {
      screenshot: () => {
        asked.push({ what: 'screenshot', own: driver.page === first });
        return Promise.resolve({ data: Buffer.from('png'), sideEffects: [], format: 'png' });
      },
      pdf: () => {
        asked.push({ what: 'pdf', own: driver.page === first });
        return Promise.resolve({ data: Buffer.from('%PDF'), sideEffects: [] });
      },
    });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 10_000,
    });
    // Keeping the picture takes until the next request was served: the
    // extract's step gives up before, and its capture goes on once the
    // picture was kept.
    const dir = await mkdtemp(path.join(tmpdir(), 'kage-given-up-'));
    const writer = new ArtifactWriter(dir);
    let kept: () => void = () => undefined;
    const keeping = new Promise<void>((resolve) => {
      kept = resolve;
    });
    const slow: OperationEnv = {
      artifacts: {
        write: async (...args: Parameters<ArtifactWriter['write']>) => {
          await keeping;
          return writer.write(...args);
        },
      } as unknown as ArtifactWriter,
      defaultArtifactPrefix: 'sidecar/test',
    };
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          {
            action: 'extract',
            capture: { ...capture, screenshot: { full_page: false, format: 'png' }, pdf: {} },
            timeout_ms: 300,
          },
        ],
        capture,
      },
      slow,
      (event) => events.push(event),
    );
    try {
      const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
      expect(steps[1]?.error).toMatch(/^extract did not finish within \d+ ms$/);
      // The next request is given a fresh tab, while the extract still waits.
      const next = await navigate(on, site('/b'));
      expect(next.error).toBeNull();
      expect(tabs.fresh).toBe(1);
      kept();
      await sleep(200);
      // The extract asked for its picture of its own tab, and for no print
      // of the tab the next request was given.
      expect(asked).toEqual([{ what: 'screenshot', own: true }]);
    } finally {
      kept();
      await rm(dir, { recursive: true, force: true });
    }
  });

  it('writes nothing of a capture whose step ran out of time, and leaves the final page as it is (F557)', async () => {
    const { driver } = scriptedDriver();
    let taken: () => void = () => undefined;
    const taking = new Promise<void>((resolve) => {
      taken = resolve;
    });
    // The step's picture is there only while the flow reads its final page.
    Object.assign(driver, {
      screenshot: async () => {
        await taking;
        return { data: Buffer.from('png'), sideEffects: [], format: 'png' };
      },
    });
    const { page } = driver;
    const content = page.content.bind(page);
    page.content = async (...args) => {
      taken();
      await sleep(200);
      return content(...args);
    };
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 10_000,
    });
    const written: string[] = [];
    const artifacts = {
      write: (name: string) => {
        written.push(name);
        return Promise.resolve({ path: name, bytes: 3, sha256: '', content_type: 'image/png' });
      },
    } as unknown as ArtifactWriter;
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          {
            action: 'extract',
            capture: { ...capture, dom: false, screenshot: { full_page: false, format: 'png' } },
            timeout_ms: 300,
          },
        ],
        capture: { ...capture, dom: true },
      },
      { artifacts, defaultArtifactPrefix: 'sidecar/test' },
      (event) => events.push(event),
    );
    expect(events.flatMap((event) => (event.type === 'step' ? [event.error] : []))).toEqual([
      null,
      expect.stringMatching(/^extract did not finish within/),
    ]);
    const final = events.flatMap((event) => (event.type === 'final' ? [event.result] : []))[0];
    expect(final?.dom_html).not.toBeNull();
    expect([written, final?.documents_truncated]).toEqual([[], false]);
  });

  it('takes a read that waits for the next document past the limit for a timeout of where the tab was sent, not a stuck renderer (flow-01)', async () => {
    const { session: on, tabs } = session(1000);
    const dead = site('/dead');
    const run = await flowOn(on, [
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}`) },
      { action: 'wait_for', ms: 20 },
      { action: 'assert', text_contains: 'A page' },
    ]);
    expect(run.steps.map((step) => [step.action, step.ok])).toEqual([
      ['goto', true],
      ['wait_for', true],
      ['assert', false],
    ]);
    // The look at the focus around each step does not ask a page that
    // waits for its next document: no step waits out the limit for it.
    expect(run.steps[1]?.duration_ms).toBeLessThan(500);
    // The step that read reports a timeout of the address that did not
    // answer, which Kage books to it.
    const failed = run.steps[2]?.error ?? '';
    expect(failed).toMatch(/^timeout: /);
    expect(failed).toContain(dead);
    expect(failed).not.toContain('renderer is stuck');
    expect(run.final?.result.error).toMatchObject({ code: 'timeout' });
    expect(run.final?.result.error?.message).toContain(dead);
    expect(run.final?.result.unanswered_url).toBe(dead);
    expect(run.final?.result).toMatchObject({ dom_html: null, title: null });

    // The next request gets a fresh tab, as it would after any flow, and is served.
    const next = await navigate(on, site('/after'));
    expect(tabs.fresh).toBe(1);
    expect(next.error).toBeNull();
  });

  it('reads the page again once the document the tab waited for came (flow-01)', async () => {
    const { session: on } = session(200);
    const there = site('/there');
    const run = await flowOn(on, [
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(there)}&answers=1500`) },
      { action: 'extract', capture },
      { action: 'wait_for', ms: 1800 },
      { action: 'extract', capture },
    ]);
    expect(run.steps.map((step) => step.ok)).toEqual([true, true, true, true]);
    // While the tab waited past the limit, nothing of the page was read.
    expect(run.steps[1]?.capture).toMatchObject({
      error: { code: 'timeout' },
      unanswered_url: there,
      dom_html: null,
    });
    // Once it came, it is read as any page is.
    expect(run.steps[3]?.capture).toMatchObject({
      error: null,
      final_url: there,
      title: 'Where it went',
      unanswered_url: null,
    });
    expect(run.final?.result.error).toBeNull();
  });

  it('still takes a page whose reads go unanswered once the tab waits for nothing for a stuck one (flow-01)', async () => {
    const { session: on } = session(200);
    // The page's script sent the tab on, the request failed, and the
    // page's own script never yields.
    const run = await flowOn(on, [
      {
        action: 'goto',
        url: site(`/stuck-page?waits=${encodeURIComponent(site('/gone'))}&breaks=20`),
      },
      { action: 'wait_for', ms: 60 },
      { action: 'assert', selector: 'p' },
    ]);
    expect(run.steps.map((step) => step.ok)).toEqual([true, true, false]);
    expect(run.steps[2]?.error).toContain('renderer is stuck');
    expect(run.final?.result.error?.message).toContain('renderer is stuck');
  });

  it('waits for nothing after a goto the browser broke off, and takes a page that then answers no read for a stuck one (flow-01)', async () => {
    const { session: on } = session(200);
    const run = await flowOn(on, [
      { action: 'goto', url: site('/a') },
      { action: 'goto', url: site('/stuck-brokenoff') },
    ]);
    expect(run.steps.map((step) => step.ok)).toEqual([true, false]);
    // The load was broken off: the tab shows the page before and waits for
    // no document, so a read it never answers is a stuck renderer's.
    expect(run.final?.result.error?.message).toContain('renderer is stuck');
    expect(run.final?.result.final_url).toBe(site('/a'));
  });

  it('reports a step that failed while the tab waited for a page that never came as that timeout (flow-01)', async () => {
    const { session: on, tabs } = session(200);
    const dead = site('/dead');
    const run = await flowOn(on, [
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}`) },
      { action: 'wait_for', url: '**/dead', timeout_ms: 600 },
    ]);
    const failed = run.steps[1]?.error ?? '';
    // The step's own words follow the timeout of where the tab was sent.
    expect(failed).toMatch(/^timeout: the page the tab was sent to \(/);
    expect(failed).toContain(dead);
    expect(failed).toMatch(/the URL did not match \*\*\/dead within \d+ ms/);
    expect(run.final?.result).toMatchObject({ error: { code: 'timeout' }, unanswered_url: dead });

    // An engine whose reads the page before answers (Firefox) reports it
    // so too: the flow waited for that page as Chrome's reads do (F235).
    tabs.readsWait = false;
    const answering = await flowOn(on, [
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}&reads`) },
      { action: 'wait_for', url: '**/dead', timeout_ms: 600 },
    ]);
    const firefox = answering.steps[1]?.error ?? '';
    expect(firefox).toMatch(/^timeout: the page the tab was sent to \(/);
    expect(firefox).toMatch(/the URL did not match \*\*\/dead within \d+ ms/);
    expect(answering.final?.result).toMatchObject({
      error: { code: 'timeout' },
      unanswered_url: dead,
    });
  });

  it('ends a flow whose page was sent where nothing answers as a timeout on Firefox too, not with the page before (F235)', async () => {
    const dead = site('/dead');
    for (const readsWait of [true, false]) {
      const { session: on, tabs } = session(300);
      tabs.readsWait = readsWait;
      // Firefox's page before answers its reads meanwhile (`reads`).
      const sent = site(`/a?waits=${encodeURIComponent(dead)}${readsWait ? '' : '&reads'}`);
      const run = await flowOn(on, [
        { action: 'goto', url: sent },
        { action: 'wait_for', ms: 20 },
      ]);
      expect(run.steps.map((step) => step.ok)).toEqual([true, true]);
      const result = run.final?.result;
      expect(result?.error, String(readsWait)).toMatchObject({ code: 'timeout' });
      expect(result?.error?.message).toContain(dead);
      expect(result).toMatchObject({ unanswered_url: dead, title: null, dom_html: null });
    }
  });

  it('fails a step that reads the page the tab was sent to on Firefox as that address timing out, and holds no step that acts (F235)', async () => {
    const dead = site('/dead');
    const sent = site(`/a?waits=${encodeURIComponent(dead)}&reads`);
    for (const step of [
      { action: 'assert', text_contains: 'A page' },
      { action: 'assert', selector: 'p' },
    ] as const) {
      const { session: on, tabs } = session(300);
      tabs.readsWait = false;
      const run = await flowOn(on, [{ action: 'goto', url: sent }, step]);
      expect(run.steps[1], step.action).toMatchObject({ ok: false });
      expect(run.steps[1]?.duration_ms ?? Infinity).toBeLessThan(1000);
      expect(run.steps[1]?.error ?? '').toMatch(/^timeout: the page the tab was sent to \(/);
      expect(run.steps[1]?.error).toContain(dead);
      expect(run.final?.result).toMatchObject({
        error: { code: 'timeout' },
        unanswered_url: dead,
      });
    }
    // A click goes to the page the tab shows, as the person's would: what
    // the site sees does not change.
    const { session: on, tabs } = session(300);
    tabs.readsWait = false;
    const run = await flowOn(on, [
      { action: 'goto', url: sent },
      {
        action: 'click',
        selector: `a[href="${site('/elsewhere')}"]`,
        human: false,
        timeout_ms: 2000,
      },
    ]);
    expect(run.steps[1], run.steps[1]?.error ?? '').toMatchObject({ ok: true });
    expect(run.steps[1]?.duration_ms ?? Infinity).toBeLessThan(250);
  });

  it.each([true, false])(
    'waits for an element of the page the tab was sent to as long as the step has (reads wait: %s, F687)',
    async (readsWait) => {
      const there = site('/there');
      const flowTo = async (
        answers: number | null,
        step: { timeout_ms?: number },
        flowMs?: number,
      ) => {
        const { session: on, tabs } = session(300);
        tabs.readsWait = readsWait;
        if (readsWait) {
          // Chrome's own wait finds the element once the page is there.
          tabs.bare = answers === null;
          tabs.appears = (answers ?? 0) + 50;
        }
        const sent = [
          `waits=${encodeURIComponent(there)}`,
          ...(readsWait ? [] : ['reads']),
          ...(answers === null ? [] : [`answers=${String(answers)}`]),
        ].join('&');
        const { steps, final } = await flowOn(
          on,
          [
            { action: 'goto', url: site(`/a?${sent}`) },
            { action: 'wait_for', selector: 'p', ...step },
          ],
          flowMs,
        );
        return { step: steps[1], result: final?.result };
      };
      // It comes after the read limit and within the step's time.
      const late = await flowTo(900, { timeout_ms: 5000 });
      expect(late.step).toMatchObject({ ok: true, error: null });
      expect(late.result).toMatchObject({ error: null, final_url: there });
      // It never comes: the timeout of its address, once the step's time is over.
      const never = await flowTo(null, { timeout_ms: 900 });
      expect(never.step?.error ?? '').toMatch(/^timeout: the page the tab was sent to \(/);
      expect(never.step?.error).toContain(there);
      expect(never.step?.error).toContain('no element matched p within');
      expect(never.step?.duration_ms ?? 0).toBeGreaterThan(850);
      expect(never.result).toMatchObject({ error: { code: 'timeout' }, unanswered_url: there });
      // A step shorter than the read limit fails by itself: the page may yet come.
      const short = await flowTo(null, { timeout_ms: 100 });
      expect(short.step?.error ?? '').toMatch(/^no element matched p within/);
      // The flow's time bounds a step that names none.
      const flowEnds = await flowTo(null, {}, 900);
      expect(flowEnds.step?.error ?? '').toMatch(/^timeout: the page the tab was sent to \(/);
      expect(flowEnds.step?.duration_ms ?? Infinity).toBeLessThan(1500);
    },
  );

  it('asks nothing of the page for a held read whose step was given up, when the page it held for comes (F235, F252, review)', async () => {
    const dead = site('/dead');
    const { session: on, tabs } = session(5000);
    tabs.readsWait = false;
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'assert', selector: '#given-up', timeout_ms: 200 },
        ],
        capture,
      },
      env,
      (event) => {
        if (event.type === 'step' && event.index === 0) {
          tabs.sendOn(dead);
        }
        if (event.type === 'step' && event.index === 1) {
          // The page the step held for comes after the flow gave it up.
          setTimeout(() => {
            tabs.goes(dead);
          }, 100);
        }
      },
    );
    await sleep(200);
    // Whether it is one at all the browser was asked before the flow (F701).
    const asked = tabs.reads.filter((read) => read.what.includes('#given-up'));
    expect(asked.filter((read) => !read.what.includes('createDocumentFragment'))).toEqual([]);
  });

  it('fails no step that acts where a load the tab waited for failed and the tab still shows its page (F273, review)', async () => {
    const { session: on, tabs } = session(300);
    tabs.readsWait = false;
    tabs.appears = 300;
    tabs.failure = 'NS_ERROR_FAILURE';
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          {
            action: 'click',
            selector: `a[href="${site('/elsewhere')}"]`,
            human: false,
            timeout_ms: 2000,
          },
        ],
        capture,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          tabs.sendOn(site('/file'), true, true);
        }
      },
    );
    const clicked = events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
    expect(clicked, clicked?.error ?? '').toMatchObject({ ok: true });
  });

  it('fails a wait at once where Firefox shows its own page under the address that answered an error with nothing (F273, review)', async () => {
    const refused = site('/refused');
    for (const wait of [
      { action: 'wait_for', url: '**/refused', timeout_ms: 3000 },
      { action: 'wait_for', selector: '#never', timeout_ms: 3000 },
    ] as const) {
      const { session: on, tabs } = session(300);
      tabs.readsWait = false;
      tabs.bare = true;
      const events: FlowEvent[] = [];
      await on.flow(
        { actions: [{ action: 'goto', url: site('/a') }, wait], capture },
        env,
        (event) => {
          events.push(event);
          if (event.type === 'step' && event.index === 0) {
            tabs.refuses(refused);
          }
        },
      );
      const failed = events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
      const which = JSON.stringify(wait);
      expect(failed?.ok, which).toBe(false);
      expect(failed?.error ?? '', which).toMatch(/^navigation_failed: the browser could not load /);
      expect(failed?.error, which).toContain(refused);
      expect(failed?.duration_ms ?? Infinity, which).toBeLessThan(1000);
    }
  });

  it('fails a wait for an element or an address at once where the tab shows the browser’s own error page (F273)', async () => {
    for (const wait of [
      { action: 'wait_for', selector: '#never', timeout_ms: 3000 },
      { action: 'wait_for', url: '**/never', timeout_ms: 3000 },
    ] as const) {
      for (const readsWait of [true, false]) {
        const { session: on, tabs } = session(300);
        tabs.readsWait = readsWait;
        tabs.bare = true;
        tabs.failure = 'net::ERR_CONNECTION_REFUSED';
        const refused = site('/refused');
        const events: FlowEvent[] = [];
        await on.flow(
          { actions: [{ action: 'goto', url: site('/a') }, wait], capture },
          env,
          (event) => {
            events.push(event);
            if (event.type === 'step' && event.index === 0) {
              tabs.sendOn(refused, true);
            }
          },
        );
        const failed = events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
        const which = `${JSON.stringify(wait)} ${String(readsWait)}`;
        expect(failed?.ok, which).toBe(false);
        expect(failed?.error ?? '', which).toMatch(
          /^navigation_failed: the browser could not load /,
        );
        expect(failed?.error).toContain(refused);
        expect(failed?.duration_ms ?? Infinity, which).toBeLessThan(1000);
      }
    }
  });

  it('turns the driver’s wheel until the page is there, where one turn does not take it that far (F530)', async () => {
    const { session: on, driver } = session(5000);
    const page = driver.page;
    const evaluate = page.evaluate.bind(page);
    const turns: number[] = [];
    let scrollY = 0;
    // The browser moves by no more than a window's height at a time, up and down.
    const wheel = (_x: number, y: number) => {
      turns.push(Math.round(y));
      scrollY += Math.max(-800, Math.min(800, y));
      return Promise.resolve();
    };
    Object.assign(page, {
      evaluate: (expression: string) =>
        expression.includes('iw: innerWidth')
          ? Promise.resolve({ iw: 1200, ih: 800, ow: 1200, oh: 885, sy: scrollY, sh: 4000 })
          : evaluate(expression),
      mouse: { move: () => Promise.resolve(), wheel },
    });
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          ...[0.75, 0.75, 0].map((depth) => ({ action: 'scroll', depth, human: false }) as const),
        ],
        capture,
      },
      env,
      (event) => {
        events.push(event);
      },
    );
    expect(events.flatMap((event) => (event.type === 'step' ? [event.error] : []))).toEqual([
      null,
      null,
      null,
      null,
    ]);
    // Down in three turns, one that has nowhere to go, and up in three.
    expect(turns).toEqual([2400, 1600, 800, 0, -2400, -1600, -800]);
  });

  it('ends the driver’s scroll only once the page has drawn what the wheel did (F743)', async () => {
    // How the page draws: after so many looks, or never.
    const scrolled = async (blank: number, timeout_ms: number) => {
      const { session: on, driver } = session(5000);
      const page = driver.page;
      const evaluate = page.evaluate.bind(page);
      let scrollY = 0;
      let due = 0;
      let asked = 0;
      Object.assign(page, {
        evaluate: async (expression: string) => {
          if (expression === readPainted(1000)) {
            asked += 1;
            if (asked <= blank) {
              await sleep(300);
              return false;
            }
            scrollY += due;
            due = 0;
            return true;
          }
          return expression.includes('iw: innerWidth')
            ? { iw: 1200, ih: 800, ow: 1200, oh: 885, sy: scrollY, sh: 4000 }
            : evaluate(expression);
        },
        mouse: {
          move: () => Promise.resolve(),
          wheel: (_x: number, y: number) => {
            due += y;
            return Promise.resolve();
          },
        },
      });
      const steps: (string | null)[] = [];
      let at = 0;
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'scroll', depth: 0.75, human: false, timeout_ms },
          ],
          capture,
        },
        env,
        (event) => {
          if (event.type === 'step') {
            steps.push(event.error);
            at = scrollY;
          }
        },
      );
      const askedThen = asked;
      await sleep(700);
      expect(asked - askedThen).toBeLessThanOrEqual(1);
      return { error: steps[1], at };
    };
    expect(await scrolled(0, 5000)).toEqual({ error: null, at: 2400 });
    // Blank for longer than a page that stands still is looked at.
    expect(await scrolled(3, 5000)).toEqual({ error: null, at: 2400 });
    expect(await scrolled(Infinity, 1000)).toEqual({
      error: expect.stringContaining('scroll did not finish within 1000 ms') as string,
      at: 0,
    });
  }, 15_000);

  it('turns the driver’s wheel no more on a page that goes its own way (F530)', async () => {
    const { session: on, driver } = session(5000);
    const page = driver.page;
    const evaluate = page.evaluate.bind(page);
    let turns = 0;
    let scrollY = 1000;
    // Each turn is answered with a way in the other direction.
    const wheel = () => {
      turns += 1;
      scrollY -= 100;
      return Promise.resolve();
    };
    Object.assign(page, {
      evaluate: (expression: string) =>
        expression.includes('iw: innerWidth')
          ? Promise.resolve({ iw: 1200, ih: 800, ow: 1200, oh: 885, sy: scrollY, sh: 4000 })
          : evaluate(expression),
      mouse: { move: () => Promise.resolve(), wheel },
    });
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'scroll', depth: 0.75, human: false },
        ],
        capture,
      },
      env,
      () => undefined,
    );
    expect(turns).toBe(1);
  });

  // Its driver may hand over the answer it replaced, status and all, or not.
  it.each([200, 403])(
    'names the address where Chrome shows its own page in place of an answer the tab was sent on to: %i (F582)',
    async (status) => {
      const { session: on, tabs } = session(5000);
      tabs.bare = true;
      const replaced = site('/replaced');
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'wait_for', selector: '#never', timeout_ms: 3000 },
          ],
          capture,
        },
        env,
        (event) => {
          events.push(event);
          if (event.type === 'step' && event.index === 0) {
            tabs.goes(replaced, 'chrome-error://chromewebdata/', status);
          }
        },
      );
      const failed = events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
      expect(failed?.error ?? '').toMatch(/^navigation_failed: the browser could not load /);
      expect(failed?.error).toContain(replaced);
      const final = events.flatMap((event) => (event.type === 'final' ? [event.result] : []))[0];
      expect(final).toMatchObject({
        final_url: replaced,
        dom_html: null,
        error: { code: 'navigation_failed' },
      });
      expect(final?.error?.message).toContain(replaced);
    },
  );

  const FF_PAGE = site('/a');
  /** A flow on Firefox whose page is sent on by `leaves` before its next steps. */
  const sentFrom = async (
    leaves: (tabs: ReturnType<typeof scriptedDriver>['tabs']) => void,
    steps: FlowRequest['actions'],
  ) => {
    const { session: on, tabs } = session(5000);
    tabs.readsWait = false;
    const events: FlowEvent[] = [];
    await on.flow(
      { actions: [{ action: 'goto', url: FF_PAGE }, ...steps], capture, timeout_ms: 20_000 },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          leaves(tabs);
        }
      },
    );
    const ran = events.flatMap((event) => (event.type === 'step' ? [event] : [])).slice(1);
    const final = events.flatMap((event) => (event.type === 'final' ? [event.result] : []))[0];
    return { on, tabs, ran, final };
  };

  // The answer is heard, its end told and the page shown one after the
  // other, and the flow's last look may fall between any two of them. The
  // first is what Camoufox 156 told of an empty `403`.
  const NO_BODY = 'NS_ERROR_NET_EMPTY_RESPONSE';
  it.each([
    ['finished at once, shown a moment later', null, 0, 20],
    ['finished at once, shown on a slow machine', null, 0, 700],
    ['finished after it is shown', null, 120, 60],
    ['failed, and shown a moment later', NO_BODY, 30, 90],
    ['failed after it is shown', NO_BODY, 120, 60],
  ])(
    'reports an empty error answer a link led to as one, not Firefox’s own page nor the page before: %s (F726)',
    async (_what, failure, ends, shows) => {
      const empty = site('/empty');
      for (const via of [undefined, site('/r')]) {
        const { final } = await sentFrom((tab) => {
          tab.replaces(empty, failure, ends, shows, via);
        }, []);
        expect(final, via).toMatchObject({
          final_url: empty,
          status: 403,
          title: null,
          dom_html: null,
          unanswered_url: null,
          error: { code: 'navigation_failed' },
        });
        expect(final?.error?.message, via).toContain(empty);
        expect(final?.documents.at(-1), via).toBe(empty);
      }
    },
  );

  it.each([
    ['at once', 1],
    ['a moment later', 20],
    ['on a slow machine', 700],
  ])(
    'reports the page a link led to where Firefox shows it %s after it finished, not the one before (F727)',
    async (_when, shows) => {
      const next = site('/next');
      for (const via of [undefined, site('/r')]) {
        const { final } = await sentFrom((tab) => {
          const hop = via === undefined ? null : tab.answer(via, 302, next);
          const there = tab.answer(next, 203, undefined, hop?.request());
          for (const answer of hop === null ? [there] : [hop, there]) {
            tab.reports('request', answer.request());
            tab.reports('response', answer);
            tab.reports('requestfinished', answer.request());
          }
          setTimeout(() => {
            tab.brings(next);
          }, shows);
        }, []);
        expect(final, via).toMatchObject({
          final_url: next,
          status: 203,
          error: null,
          unanswered_url: null,
          redirects: via === undefined ? [] : [{ url: via, status: 302 }],
        });
        expect(final?.documents.at(-1), via).toBe(next);
      }
    },
  );

  /**
   * A flow whose page is sent on, played as the engine at hand tells of it:
   * asked, answered after `answers` ms, first by a redirect with `via`, shown
   * 30 ms later, loaded `loads` ms after that or never. Until the next page is
   * shown Chrome answers no read, and Firefox's page before answers them all.
   */
  const goingOn = async (
    readsWait: boolean,
    actions: FlowRequest['actions'],
    next: {
      via?: boolean;
      answers: number;
      loads: number | null;
      /** The page goes on once more, so many ms after it was shown. */
      again?: number;
      /** The page before gives itself another address meanwhile. */
      relabels?: boolean;
      /** How long the click or the key itself takes. */
      takes?: number;
    },
    more: Pick<FlowRequest, 'behavior' | 'timeout_ms'> = {},
  ) => {
    const { session: on, tabs, driver } = session(5000);
    tabs.readsWait = readsWait;
    const { page } = driver;
    Object.assign(driver, {
      screenshot: () =>
        Promise.resolve({ data: Buffer.from('png'), sideEffects: [], format: 'png' }),
      pdf: () => Promise.resolve({ data: Buffer.from('%PDF-'), sideEffects: [] }),
    });
    let shown = Promise.resolve();
    let state = 'complete';
    const asks: string[] = [];
    const evaluate = page.evaluate.bind(page);
    page.evaluate = async <T>(expression: string) => {
      asks.push(expression);
      if (readsWait) {
        await shown;
      }
      return expression.endsWith('document.readyState')
        ? (state as T)
        : await evaluate<T>(expression);
    };
    const goes = (to: string, by: { via?: boolean; again?: number }) => {
      let comes: () => void = () => undefined;
      shown = new Promise((resolve) => {
        comes = resolve;
      });
      const hop = by.via === true ? tabs.answer(site('/r'), 302, to) : null;
      const there = tabs.answer(to, 200, undefined, hop?.request());
      if (hop !== null) {
        tabs.reports('request', hop.request());
        tabs.reports('response', hop);
        tabs.reports('requestfinished', hop.request());
      }
      tabs.reports('request', there.request());
      setTimeout(() => {
        tabs.reports('response', there);
        tabs.reports('requestfinished', there.request());
        setTimeout(() => {
          state = 'interactive';
          tabs.brings(to);
          comes();
          const { again } = by;
          if (again !== undefined) {
            setTimeout(() => {
              goes(site('/last'), {});
            }, again);
          }
          if (next.loads !== null) {
            setTimeout(() => {
              state = 'complete';
              tabs.reports('load', undefined);
            }, next.loads);
          }
        }, 30);
      }, next.answers);
    };
    const leaves = async () => {
      if (next.takes !== undefined) {
        await new Promise((resolve) => setTimeout(resolve, next.takes));
      }
      goes(site('/next'), next);
      if (next.relabels === true) {
        tabs.writes(`${FF_PAGE}?moved=1`);
      }
    };
    page.click = leaves;
    Object.assign(page.keyboard, { press: leaves });
    // The driver's word is of the page before, which has loaded.
    page.waitForLoadState = () => Promise.resolve();
    const steps: (Extract<FlowEvent, { type: 'step' }> & { state: string; asked: number })[] = [];
    let result: PageResult | null = null;
    const began = Date.now();
    await on.flow(
      { actions: [{ action: 'goto', url: FF_PAGE }, ...actions], capture, ...more },
      env,
      (event) => {
        if (event.type === 'step') {
          steps.push({ ...event, state, asked: asks.splice(0).length });
        } else if (event.type === 'final') {
          ({ result } = event);
        }
      },
    );
    return { steps, result: result as PageResult | null, took: Date.now() - began };
  };
  const follow = { action: 'click', selector: 'a', human: false } as const;
  const extract = { action: 'extract', capture } as const;
  const paced = { behavior: { pace: { dwell_ms: 0, min_dwell_ms: 0, wander: false } } } as const;
  const ENGINES = [
    ['Firefox', false],
    ['Chrome', true],
  ] as const;

  it.each(ENGINES)(
    'waits for the load of the page a click led to, not of the one before, which the tab still shows as the answer comes (%s, F730)',
    async (_engine, readsWait) => {
      for (const next of [
        { answers: 0, loads: 200 },
        { answers: 400, loads: 200 },
        { via: true, answers: 400, loads: 200 },
      ]) {
        const { steps, result } = await goingOn(readsWait, [follow], next, paced);
        const which = JSON.stringify(next);
        // The step is over once the page has loaded.
        expect(steps[1], which).toMatchObject({ ok: true, error: null, state: 'complete' });
        expect(steps[1]?.duration_ms, which).toBeGreaterThan(next.answers + 200);
        expect(result, which).toMatchObject({ final_url: site('/next'), error: null });
        expect(result?.timing.load_ms, which).not.toBeNull();
      }
    },
    20_000,
  );

  it.each(ENGINES)(
    'captures the page that is on its way once it has loaded, whatever step sent the tab there (%s, F732)',
    async (_engine, readsWait) => {
      for (const [actions, next, more] of [
        // No step watches it: a click of the driver's own, a select, a script.
        [[follow], { answers: 0, loads: 300 }, {}],
        [[follow], { via: true, answers: 500, loads: 300 }, {}],
        [[follow, extract], { via: true, answers: 500, loads: 300 }, {}],
        // It answers once the step's own watch is over.
        [[follow], { answers: 1600, loads: 300 }, paced],
        [[follow, extract], { via: true, answers: 1600, loads: 300 }, paced],
        // It goes on by itself, as it was shown.
        [[follow], { answers: 100, loads: 300, again: 50 }, {}],
      ] as const) {
        const { steps, result } = await goingOn(readsWait, [...actions], next, more);
        const which = JSON.stringify([actions.length, next]);
        const last = 'again' in next ? site('/last') : site('/next');
        for (const seen of [...steps.flatMap(({ capture: got }) => got ?? []), result]) {
          expect(seen, which).toMatchObject({ final_url: last, status: 200, error: null });
          expect(seen?.timing.load_ms, which).not.toBeNull();
        }
      }
    },
    30_000,
  );

  it.each(ENGINES)(
    'waits for a page that never loads once, for 4 s, and gives it as it is (%s, F732)',
    async (_engine, readsWait) => {
      const never = { answers: 0, loads: null };
      const { steps, result, took } = await goingOn(
        readsWait,
        [follow, extract, extract, extract],
        never,
      );
      expect(steps.map(({ ok }) => ok)).toEqual([true, true, true, true, true]);
      expect(steps[2]?.duration_ms).toBeGreaterThan(3800);
      expect(took).toBeLessThan(5500);
      for (const seen of [steps[4]?.capture, result]) {
        expect(seen).toMatchObject({ final_url: site('/next'), error: null });
        expect(seen?.timing.load_ms).toBeNull();
      }
      // Pages that follow one another have those 4 s together.
      const on = await goingOn(readsWait, [follow], { ...never, again: 2500 });
      expect(on.result).toMatchObject({ final_url: site('/last'), error: null });
      expect(on.took).toBeLessThan(5500);
      // The watch of a click waited for it already.
      const watched = await goingOn(readsWait, [follow, extract], never, paced);
      expect(watched.steps[2]?.duration_ms).toBeLessThan(1000);
      const [, click] = watched.steps;
      expect((click?.duration_ms ?? Infinity) - (click?.paced_ms ?? 0)).toBeLessThan(5600);
    },
    30_000,
  );

  it.each(ENGINES)(
    'waits for no load of a page that a wait_for was met on, that has loaded, or that the flow has no time for (%s, F732)',
    async (_engine, readsWait) => {
      const never = { answers: 0, loads: null };
      const met = await goingOn(
        readsWait,
        [follow, { action: 'wait_for', selector: 'p' }, extract],
        never,
      );
      expect(met.steps.map(({ ok }) => ok)).toEqual([true, true, true, true]);
      expect(met.steps[3]?.capture).toMatchObject({ final_url: site('/next'), error: null });
      expect(met.took).toBeLessThan(2000);
      // Its own time is short: what the capture itself takes is left to it.
      const short = await goingOn(readsWait, [follow], never, { timeout_ms: 4600 });
      expect(short.result).toMatchObject({ final_url: site('/next'), error: null });
      expect(short.took).toBeLessThan(2000);
      // Nothing is on its way: the page is not even asked.
      const still = await goingOn(readsWait, [{ action: 'wait_for', ms: 1 }], never);
      expect(still.result?.timing.load_ms).not.toBeNull();
      expect(still.took).toBeLessThan(1000);
    },
    20_000,
  );

  it.each(ENGINES)(
    'holds no click for a page that has not answered as its watch ends, where the page before gave itself another address (%s, F732)',
    async (_engine, readsWait) => {
      const { steps, result } = await goingOn(
        readsWait,
        [follow],
        { answers: 3000, loads: 300, relabels: true },
        paced,
      );
      const [, click] = steps;
      expect(click).toMatchObject({ ok: true, error: null });
      expect((click?.duration_ms ?? Infinity) - (click?.paced_ms ?? 0)).toBeLessThan(2000);
      // The capture waits for it.
      expect(result).toMatchObject({ final_url: site('/next'), error: null });
      expect(result?.timing.load_ms).not.toBeNull();
    },
    20_000,
  );

  it.each(ENGINES)(
    'holds no click for a page that has not answered as its watch ends, where a redirect to it has (%s, F733)',
    async (_engine, readsWait) => {
      // The last one answers just as the watch ends: its load is waited for.
      for (const [answers, held] of [
        [3000, false],
        [1190, true],
      ] as const) {
        const { steps, result } = await goingOn(
          readsWait,
          [follow],
          { via: true, answers, loads: 300 },
          paced,
        );
        const [, click] = steps;
        expect(click, String(answers)).toMatchObject({ ok: true, error: null });
        if (!held) {
          expect((click?.duration_ms ?? Infinity) - (click?.paced_ms ?? 0)).toBeLessThan(2000);
        }
        // The capture waits for the page.
        expect(result, String(answers)).toMatchObject({ final_url: site('/next'), error: null });
        expect(result?.timing.load_ms, String(answers)).not.toBeNull();
      }
    },
    20_000,
  );

  // What is still out as the time of the step ends is the capture's to wait for.
  it.each(
    ENGINES.flatMap(([engine, readsWait]) =>
      (
        [
          ['answers late, behind a redirect', { via: true, answers: 4000, loads: 300 }],
          ['answers late, after a slow hand', { answers: 2000, loads: 300, takes: 2300 }],
          ['never loads', { answers: 100, loads: null }],
          ['never loads, behind a redirect', { via: true, answers: 100, loads: null }],
        ] as const
      ).flatMap(([page, next]) =>
        (['click', 'Enter'] as const).map((by) => [by, page, engine, readsWait, next] as const),
      ),
    ),
  )(
    'ends a step within its own time, and as done: %s to a page that %s (%s, F733)',
    async (by, _page, _engine, readsWait, next) => {
      const { steps, result } = await goingOn(
        readsWait,
        [
          by === 'click'
            ? { ...follow, timeout_ms: 3000 }
            : { action: 'press', key: 'Enter', human: false, timeout_ms: 3000 },
        ],
        next,
        paced,
      );
      expect(steps[1]).toMatchObject({ ok: true, error: null });
      expect((steps[1]?.duration_ms ?? Infinity) - (steps[1]?.paced_ms ?? 0)).toBeLessThan(3000);
      expect(result).toMatchObject({ final_url: site('/next'), error: null });
      expect(result?.timing.load_ms === null).toBe(next.loads === null);
    },
    20_000,
  );

  it.each(ENGINES)(
    'waits on for a page that a wait before had no time for (%s, F732)',
    async (_engine, readsWait) => {
      for (const [actions, next, more] of [
        // The step's time was short.
        [[follow, { ...extract, timeout_ms: 1000 }], { answers: 0, loads: 1200 }, {}],
        // The page came as the click's watch was about to end.
        [[follow], { via: true, answers: 4600, loads: 1000 }, paced],
      ] as const) {
        const { steps, result } = await goingOn(readsWait, [...actions], next, more);
        const which = JSON.stringify(next);
        expect(
          steps.map(({ ok }) => ok),
          which,
        ).not.toContain(false);
        expect(result, which).toMatchObject({ final_url: site('/next'), error: null });
        expect(result?.timing.load_ms, which).not.toBeNull();
      }
    },
    20_000,
  );

  it.each(
    ENGINES.flatMap(([engine, readsWait]) =>
      (['extract', 'screenshot', 'pdf'] as const).map((what) => [what, engine, readsWait] as const),
    ),
  )(
    'gives a step’s %s of a page that never loads within the time the step has (%s, F732)',
    async (what, _engine, readsWait) => {
      for (const timeout_ms of [1000, 2500, 4000, 5000]) {
        const { steps, result } = await goingOn(
          readsWait,
          [
            follow,
            what === 'extract'
              ? { ...extract, timeout_ms }
              : what === 'pdf'
                ? { action: 'pdf', options: {}, timeout_ms }
                : {
                    action: 'screenshot',
                    options: { full_page: false, format: 'png' },
                    timeout_ms,
                  },
          ],
          { answers: 0, loads: null },
        );
        expect(steps[2], String(timeout_ms)).toMatchObject({
          ok: true,
          error: null,
          capture: { final_url: site('/next'), error: null },
        });
        // It keeps for the capture what the capture needs.
        expect(steps[2]?.duration_ms, String(timeout_ms)).toBeLessThan(
          Math.max(0, timeout_ms - 4000) + 900,
        );
        expect(result, String(timeout_ms)).toMatchObject({ final_url: site('/next') });
      }
    },
    40_000,
  );

  it('waits for no load of Firefox’s own page after a click, which never fires one (F730)', async () => {
    const { session: on, tabs, driver } = session(5000);
    tabs.readsWait = false;
    const empty = site('/empty');
    driver.page.click = () => {
      tabs.replaces(empty, null, 0, 30);
      return Promise.resolve();
    };
    driver.page.waitForLoadState = (_state, { timeout }) =>
      new Promise((_resolve, reject) => {
        setTimeout(() => {
          reject(new Error(`Timeout ${timeout}ms exceeded`));
        }, timeout);
      });
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: FF_PAGE },
          { action: 'click', selector: 'a', human: false },
        ],
        capture,
        behavior: { pace: { dwell_ms: 0, min_dwell_ms: 0, wander: false } },
      },
      env,
      (event) => {
        events.push(event);
      },
    );
    const final = events.flatMap((event) => (event.type === 'final' ? [event.result] : []))[0];
    expect(final).toMatchObject({
      final_url: empty,
      status: 403,
      dom_html: null,
      error: { code: 'navigation_failed' },
    });
    // The persona's own time before the click counts too; the wait took 4 s.
    expect(final?.timing.total_ms ?? Infinity).toBeLessThan(3000);
  });

  // As Camoufox 156 told of each; the tab stays on the page it shows.
  it.each([
    ['a file it saves', 200, '/attached', null],
    ['no content', 204, '/none', 'NS_BINDING_ABORTED'],
    ['a page the browser let go', 200, '/next', 'NS_BINDING_ABORTED'],
  ])(
    'waits no longer once Firefox says that nothing is shown of %s (F729)',
    async (_what, status, path, failure) => {
      const { final } = await sentFrom((tab) => {
        const there = tab.answer(site(path), status);
        tab.failure = failure;
        tab.reports('request', there.request());
        tab.reports('response', there);
        setTimeout(() => {
          if (failure === null) {
            tab.reports('download', { url: () => site(path) });
          }
          tab.reports(failure === null ? 'requestfinished' : 'requestfailed', there.request());
        }, 40);
      }, []);
      expect(final).toMatchObject({ final_url: FF_PAGE, status: 200, error: null });
      expect(final?.dom_html).toContain('A page');
      expect(final?.timing.total_ms ?? Infinity).toBeLessThan(700);
    },
  );

  it.each([
    ['NS_ERROR_NET_ERROR_RESPONSE', 404, undefined],
    ['NS_ERROR_NET_ERROR_RESPONSE', 404, site('/r')],
    ['NS_ERROR_NET_EMPTY_RESPONSE', 410, undefined],
    ['NS_ERROR_NET_ERROR_RESPONSE', 503, undefined],
  ])(
    'ends at once where Firefox was led to an error that names a file, and reports that answer: %s, %i, by %s (F729, F735)',
    async (failure, status, via) => {
      const to = site('/attached');
      const leaves = (tab: ReturnType<typeof scriptedDriver>['tabs']) => {
        const hop = via === undefined ? null : tab.answer(via, 302, to);
        const there = tab.answer(to, status, undefined, hop?.request());
        if (hop !== null) {
          tab.reports('request', hop.request());
          tab.reports('response', hop);
          tab.reports('requestfinished', hop.request());
        }
        tab.reports('request', there.request());
        tab.reports('response', there);
        setTimeout(() => {
          tab.failure = failure;
          tab.reports('requestfailed', there.request());
        }, 40);
      };
      const refusal =
        status < 500
          ? `the browser saves no file that came with an error (${status})`
          : `the browser could not load ${to}: it answered ${status} with a file`;
      const answered = {
        final_url: to,
        status,
        title: null,
        dom_html: null,
        unanswered_url: null,
        error: { code: 'navigation_failed', message: refusal },
      };
      // No step met it: the page went there by itself, and is reported.
      const alone = await sentFrom(leaves, []);
      expect(alone.final).toMatchObject(answered);
      expect(alone.final?.timing.total_ms ?? Infinity).toBeLessThan(700);
      // A step on the page it left, or a wait for one, goes no further.
      for (const step of [
        { action: 'scroll', depth: 0.5, human: false },
        { action: 'hover', selector: 'p', human: false },
        { action: 'wait_for', selector: '#never', timeout_ms: 5000 },
        { action: 'wait_for', url: '**/never', timeout_ms: 5000 },
      ] as const) {
        const { ran, final } = await sentFrom(leaves, [{ action: 'wait_for', ms: 150 }, step]);
        expect(ran[1], JSON.stringify(step)).toMatchObject({
          ok: false,
          error: `navigation_failed: the browser could not load ${to}: it answered ${status} with a file, which the browser does not save`,
        });
        expect(ran[1]?.duration_ms ?? Infinity).toBeLessThan(700);
        expect(final, JSON.stringify(step)).toMatchObject(answered);
      }
    },
  );

  it('fails the click that led Firefox to an error that names a file, at once (F735)', async () => {
    const to = site('/attached');
    const { session: on, tabs, driver } = session(5000);
    tabs.readsWait = false;
    driver.page.click = () => {
      const there = tabs.answer(to, 404);
      tabs.reports('request', there.request());
      setTimeout(() => {
        tabs.reports('response', there);
        tabs.failure = 'NS_ERROR_NET_ERROR_RESPONSE';
        tabs.reports('requestfailed', there.request());
      }, 100);
      return Promise.resolve();
    };
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: FF_PAGE },
          { action: 'click', selector: 'a', human: false },
          { action: 'extract', capture },
        ],
        capture,
        timeout_ms: 20_000,
        behavior: { pace: { dwell_ms: 0, min_dwell_ms: 0, wander: false } },
      },
      env,
      (event) => {
        events.push(event);
      },
    );
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    expect(steps.map((step) => step.ok)).toEqual([true, false]);
    expect(steps[1]?.error).toMatch(/^navigation_failed: the browser could not load .*404/);
    expect((steps[1]?.duration_ms ?? Infinity) - (steps[1]?.paced_ms ?? 0)).toBeLessThan(1000);
    expect(events.at(-1)).toMatchObject({
      type: 'final',
      ok: false,
      result: { final_url: to, status: 404, dom_html: null, unanswered_url: null },
    });
  });

  // A page that is there as the step begins, and one that comes while it waits.
  it.each([
    ['Firefox', false],
    ['Chrome', true],
  ])(
    'fails every step on the page %s shows in place of one it could not load, at once and with the address (F737)',
    async (_browser, readsWait) => {
      const gone = site('/gone');
      const steps = [
        { action: 'click', selector: '#never', human: false },
        { action: 'hover', selector: '#never', human: false },
        { action: 'type', selector: '#never', text: 'cars', human: false },
        { action: 'select', selector: '#never', value: 'cars', human: false },
        { action: 'click', selector: '#never' },
        { action: 'press', key: 'Tab', human: false },
        { action: 'scroll', depth: 0.5, human: false },
        { action: 'scroll', depth: 0.5 },
        { action: 'assert', selector: 'p' },
        { action: 'assert', text_contains: 'page' },
      ] as const;
      for (const step of steps) {
        for (const late of 'selector' in step && step.selector === '#never'
          ? [false, true]
          : [false]) {
          const { session: on, tabs } = session(5000);
          tabs.readsWait = readsWait;
          const events: FlowEvent[] = [];
          await on.flow(
            {
              actions: [
                { action: 'goto', url: FF_PAGE },
                { action: 'wait_for', ms: 200 },
                { ...step, timeout_ms: 6000 },
              ],
              capture,
              timeout_ms: 20_000,
            },
            env,
            (event) => {
              events.push(event);
              if (event.type === 'step' && event.index === 0) {
                // From here on the page has no element a step could find.
                tabs.bare = true;
                const falls = () => {
                  tabs.failure = readsWait ? 'net::ERR_EMPTY_RESPONSE' : 'NS_ERROR_NET_RESET';
                  const asked = tabs.answer(gone).request();
                  tabs.reports('request', asked);
                  tabs.reports('requestfailed', asked);
                  tabs.fallsTo(gone);
                };
                if (late) {
                  setTimeout(falls, 700);
                } else {
                  falls();
                }
              }
            },
          );
          const which = JSON.stringify([step, late]);
          const done = events.flatMap((event) => (event.type === 'step' ? [event] : []))[2];
          expect(done, which).toMatchObject({ action: step.action, ok: false });
          expect(done?.error, which).toMatch(/^navigation_failed: the browser could not load /);
          expect(done?.error, which).toContain(gone);
          expect(done?.duration_ms ?? Infinity, which).toBeLessThan(1500);
          expect(events.at(-1), which).toMatchObject({
            ok: false,
            result: { final_url: gone, dom_html: null, error: { code: 'navigation_failed' } },
          });
        }
      }
    },
    40_000,
  );

  it('waits for Firefox’s own page where an error broke off behind its head (F729)', async () => {
    const cut = site('/cut');
    const { final } = await sentFrom((tab) => {
      tab.replaces(cut, 'NS_ERROR_NET_PARTIAL_TRANSFER', 0, 60);
    }, []);
    expect(final).toMatchObject({
      final_url: cut,
      status: 403,
      dom_html: null,
      error: { code: 'navigation_failed' },
    });
  });

  it('waits a moment only for the page that ended behind its head, for which Firefox shows nothing (F729)', async () => {
    const { ran, final } = await sentFrom(
      (tab) => {
        tab.failure = 'NS_ERROR_NET_PARTIAL_TRANSFER';
        tab.sendOn(site('/head'), true, true);
      },
      [{ action: 'wait_for', selector: 'p', timeout_ms: 5000 }],
    );
    expect(ran[0]).toMatchObject({ ok: true, error: null });
    expect(ran[0]?.duration_ms ?? Infinity).toBeLessThan(1000);
    expect(final).toMatchObject({ final_url: FF_PAGE, error: null });
  });

  it.each([
    ['an empty error, shown a moment later', NO_BODY, 30, 90, 0],
    ['an empty error, shown before the driver told of it', NO_BODY, 120, 60, 0],
    ['an empty error that finished, shown on a slow machine', null, 0, 700, 0],
    // The first looks meet no document: the watch then waited 4 s for a `load`.
    ['an empty error whose page does not answer at first', null, 0, 20, 400],
    ['a closed connection', 'NS_ERROR_NET_RESET', null, 30, 0],
  ])(
    'fails a click that led where Firefox shows its own page, at once and with the address: %s (F731)',
    async (_what, failure, ends, shows, mute) => {
      const to = site('/empty');
      const { session: on, tabs, driver } = session(5000);
      tabs.readsWait = false;
      const evaluate = driver.page.evaluate.bind(driver.page);
      let left = false;
      driver.page.evaluate = <T>(expression: string) =>
        // Firefox never calls its own page complete.
        left && expression.endsWith('document.readyState')
          ? Promise.resolve('interactive' as T)
          : evaluate<T>(expression);
      driver.page.click = () => {
        left = true;
        if (ends === null) {
          tabs.drops(to, failure, shows);
        } else {
          tabs.replaces(to, failure, ends, shows);
        }
        tabs.mute = Date.now() + mute;
        return Promise.resolve();
      };
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: FF_PAGE },
            { action: 'click', selector: 'a', human: false },
            { action: 'extract', capture },
          ],
          capture,
          timeout_ms: 20_000,
          // A pace watches where the driver's own click leads.
          behavior: { pace: { dwell_ms: 0, min_dwell_ms: 0, wander: false } },
        },
        env,
        (event) => {
          events.push(event);
        },
      );
      const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
      expect((steps[1]?.duration_ms ?? Infinity) - (steps[1]?.paced_ms ?? 0)).toBeLessThan(1500);
      expect(steps.map((step) => step.ok)).toEqual([true, false]);
      expect(steps[1]?.error).toBe(
        `navigation_failed: the browser could not load ${to}: it shows its own error page`,
      );
      const final = events.flatMap((event) => (event.type === 'final' ? [event.result] : []))[0];
      expect(final).toMatchObject({
        final_url: to,
        status: ends === null ? null : 403,
        dom_html: null,
        error: { code: 'navigation_failed' },
      });
    },
  );

  it('waits for no page of the browser’s once the site’s own error page is there (F726)', async () => {
    const { final } = await sentFrom((tab) => {
      tab.goes(site('/missing'), site('/missing'), 404);
    }, []);
    expect(final).toMatchObject({ final_url: site('/missing'), status: 404, error: null });
    expect(final?.timing.total_ms ?? Infinity).toBeLessThan(1000);
  });

  // Whatever the order: the page went after it was looked at, and before it was read.
  it.each([
    ['Firefox', false],
    ['Chrome', true],
  ])(
    'never gives the page %s shows in place of another as the site’s, however late it comes (F726)',
    async (_browser, readsWait) => {
      const gone = site('/gone');
      const goes = (tabs: ReturnType<typeof scriptedDriver>['tabs'], how: string) => {
        const falls = () => {
          tabs.failure = readsWait ? 'net::ERR_CONNECTION_REFUSED' : 'NS_ERROR_CONNECTION_REFUSED';
          const asked = tabs.answer(gone).request();
          tabs.reports('request', asked);
          tabs.reports('requestfailed', asked);
          tabs.fallsTo(gone);
          if (how === 'mute') {
            // The first looks meet no document at all.
            tabs.mute = Date.now() + 100;
          }
        };
        if (how === 'asked') {
          tabs.whileAsked = falls;
        } else {
          tabs.whileRead = falls;
        }
      };
      const none = {
        final_url: gone,
        status: null,
        title: null,
        dom_html: null,
        screenshot: null,
        error: { code: 'navigation_failed' },
      };
      for (const how of ['asked', 'read', 'mute']) {
        // A typed address, a page in the middle of a flow, and its last one.
        const typed = session(5000);
        typed.tabs.readsWait = readsWait;
        goes(typed.tabs, how);
        expect(await navigate(typed.session, site('/a')), how).toMatchObject(none);

        for (const last of [false, true]) {
          const { session: on, tabs } = session(5000);
          tabs.readsWait = readsWait;
          const events: FlowEvent[] = [];
          await on.flow(
            {
              actions: [
                { action: 'goto', url: site('/a') },
                { action: 'extract', capture },
              ],
              capture,
              timeout_ms: 20_000,
            },
            env,
            (event) => {
              events.push(event);
              if (event.type === 'step' && event.index === (last ? 1 : 0)) {
                goes(tabs, how);
              }
            },
          );
          const step = events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
          const final = events.flatMap((event) =>
            event.type === 'final' ? [event.result] : [],
          )[0];
          expect(last ? final : step?.capture, `${how} ${String(last)}`).toMatchObject(none);
        }
      }
    },
  );

  it('keeps no picture and no PDF of the browser’s own page (F726)', async () => {
    const gone = site('/gone');
    for (const what of ['screenshot', 'pdf'] as const) {
      const written: string[] = [];
      const { session: on, tabs, driver } = session(5000);
      tabs.readsWait = false;
      const taken = () => {
        tabs.fallsTo(gone);
        return { data: Buffer.from('x'), sideEffects: [], format: 'png' as const };
      };
      driver.screenshot = () => Promise.resolve(taken());
      driver.pdf = () => Promise.resolve(taken());
      const result = await on.navigate(
        {
          url: site('/a'),
          wait: { until: 'load' },
          capture: {
            ...capture,
            screenshot:
              what === 'screenshot' ? { full_page: false, format: 'png', quality: null } : null,
            pdf: what === 'pdf' ? {} : null,
          },
        } as NavigateRequest,
        {
          ...env,
          artifacts: {
            write: (path: string) => {
              written.push(path);
              return Promise.reject(new Error('no file is written'));
            },
          } as never,
        },
      );
      expect(result, what).toMatchObject({
        dom_html: null,
        [what]: null,
        error: { code: 'navigation_failed' },
      });
      expect(written, what).toEqual([]);
    }
  });

  // What Camoufox 156 told of each, after a link, a script, a form and a
  // `meta` refresh alike.
  it.each([
    ['an app', 'whatsapp://send?text=hi', 'NS_ERROR_UNKNOWN_PROTOCOL'],
    ['a telephone number', 'tel:+4930123', 'NS_ERROR_UNKNOWN_PROTOCOL'],
    ['a mail address, of which the driver tells nothing more', 'mailto:a@shop.example', null],
    ['a file', 'file:///etc/hosts', 'NS_ERROR_DOM_BAD_URI'],
    ['a page of the browser', 'about:config', 'NS_ERROR_DOM_BAD_URI'],
    ['a blocked port', site(':6000/x'), 'NS_ERROR_PORT_ACCESS_NOT_ALLOWED'],
  ])(
    'goes on with the page Firefox keeps where its link redirects to %s (F300)',
    async (_what, to, failure) => {
      for (const wait of [
        { action: 'wait_for', selector: 'p', timeout_ms: 3000 },
        { action: 'wait_for', url: FF_PAGE, timeout_ms: 3000 },
        { action: 'wait_for', ms: 1 },
      ] as const) {
        const { ran, final } = await sentFrom(
          (tab) => {
            tab.bounces(site('/r'), to, failure, null);
          },
          [wait],
        );
        const which = JSON.stringify(wait);
        expect(ran[0], which).toMatchObject({ ok: true, error: null });
        expect(ran[0]?.duration_ms ?? Infinity, which).toBeLessThan(1000);
        expect(final, which).toMatchObject({ final_url: FF_PAGE, error: null });
      }
    },
  );

  it('finds an element itself once a script sent the tab to a mail address, where Firefox’s driver waits for that to end', async () => {
    const { session: on, tabs, driver } = session(5000);
    tabs.readsWait = false;
    // The driver finds nothing until it hears that the navigation ended.
    tabs.bare = true;
    const evaluate = driver.page.evaluate.bind(driver.page);
    let there = false;
    driver.page.evaluate = ((expression: string) =>
      expression === 'document.querySelector("p") !== null'
        ? Promise.resolve(there)
        : evaluate(expression)) as typeof evaluate;
    const run = async (leaves: boolean) => {
      there = false;
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: FF_PAGE },
            { action: 'wait_for', selector: 'p', timeout_ms: 2000 },
          ],
          capture,
          timeout_ms: 20_000,
        },
        env,
        (event) => {
          events.push(event);
          if (event.type === 'step' && event.index === 0) {
            if (leaves) {
              tabs.bounces(site('/r'), 'mailto:a@shop.example', null, null);
            }
            setTimeout(() => {
              there = true;
            }, 800);
          }
        },
      );
      return events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
    };
    const found = await run(true);
    expect(found).toMatchObject({ ok: true, error: null });
    expect(found?.duration_ms ?? 0).toBeGreaterThan(700);
    expect(found?.duration_ms ?? Infinity).toBeLessThan(1500);
    // Any other wait stays the driver's own.
    expect((await run(false))?.error).toBe('no element matched p within 2000 ms');
  });

  it('ends the driver’s click once its link went to a mail address, and not before it clicked (F573)', async () => {
    for (const clicks of [true, false]) {
      const { session: on, tabs, driver } = session(5000);
      tabs.readsWait = false;
      let given = 0;
      tabs.seen = () => given as never;
      // Firefox's never sees the navigation settled. Where the link does not
      // show, a script sends the tab there while the driver waits for it.
      driver.page.click = async (_selector, { timeout }) => {
        given += clicks ? 1 : 0;
        tabs.bounces(site('/r'), 'mailto:a@shop.example', null, null);
        await new Promise((resolve) => setTimeout(resolve, timeout));
        throw Object.assign(new Error(`Timeout ${timeout}ms exceeded`), { name: 'TimeoutError' });
      };
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: FF_PAGE },
            { action: 'click', selector: 'a', human: false, timeout_ms: 2000 },
          ],
          capture,
          timeout_ms: 20_000,
        },
        env,
        (event) => {
          events.push(event);
        },
      );
      const step = events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
      expect([clicks, step?.error]).toEqual([
        clicks,
        clicks ? null : 'click did not finish within 2000 ms',
      ]);
      if (clicks) {
        expect(step?.duration_ms ?? Infinity).toBeLessThan(1500);
      }
    }
  });

  it.each([
    ['a refused connection', 'NS_ERROR_CONNECTION_REFUSED', 110],
    ['a name no one knows', 'NS_ERROR_UNKNOWN_HOST', 110],
    ['a failure no one measured, on a slow machine', 'NS_ERROR_FAILURE', 900],
  ])(
    'lets no wait find the page that is about to go after %s (F300)',
    async (_what, failure, shows) => {
      const gone = site('/gone');
      for (const wait of [
        // The page before answers both until Firefox shows its own.
        { action: 'wait_for', selector: 'p', timeout_ms: 5000 },
        { action: 'wait_for', url: '**/*', timeout_ms: 5000 },
      ] as const) {
        const { ran, final } = await sentFrom(
          (tab) => {
            tab.drops(gone, failure, shows);
          },
          [wait],
        );
        const which = JSON.stringify(wait);
        expect(ran[0]?.error ?? '', which).toMatch(
          /^navigation_failed: the browser could not load /,
        );
        expect(ran[0]?.error, which).toContain(gone);
        expect(ran[0]?.duration_ms ?? Infinity, which).toBeLessThan(shows + 1000);
        expect(final?.error, which).toMatchObject({ code: 'navigation_failed' });
      }
    },
  );

  it.each([
    ['an address that cannot be parsed', 'http://[bad/', 'NS_ERROR_CORRUPTED_CONTENT', 70],
    ['a `data:` address, on a slow machine', 'data:text/html,x', 'NS_ERROR_CORRUPTED_CONTENT', 900],
    // As after a typed address: the name alone does not say that the page stays.
    ['an app, with an error page all the same', 'tel:+4930123', 'NS_ERROR_UNKNOWN_PROTOCOL', 70],
  ])(
    'fails a wait where Firefox shows its own page for a redirect to %s (F300)',
    async (_what, to, failure, shows) => {
      const { ran } = await sentFrom(
        (tab) => {
          tab.bounces(site('/r'), to, failure, shows);
        },
        [{ action: 'wait_for', selector: 'p', timeout_ms: 3000 }],
      );
      expect(ran[0]?.error ?? '').toMatch(/^navigation_failed: the browser could not load /);
      expect(ran[0]?.duration_ms ?? Infinity).toBeLessThan(shows + 1000);
    },
  );

  it('takes a failure the driver tells late for one all the same (F300)', async () => {
    const { final } = await sentFrom(
      (tab) => {
        tab.bounces(site('/r'), 'data:text/html,x', 'NS_ERROR_CORRUPTED_CONTENT', 900, 600);
      },
      [{ action: 'wait_for', ms: 700 }],
    );
    expect(final?.error).toMatchObject({ code: 'navigation_failed' });
  });

  it('takes a page that answers no look for none that stays (F300)', async () => {
    const { ran } = await sentFrom(
      (tab) => {
        tab.mute = Date.now() + 1000;
        tab.bounces(site('/r'), 'tel:+4930123', 'NS_ERROR_UNKNOWN_PROTOCOL', 900);
      },
      [{ action: 'wait_for', selector: 'p', timeout_ms: 5000 }],
    );
    expect(ran[0]?.error ?? '').toMatch(/^navigation_failed: the browser could not load /);
  });

  it('stops Chrome’s own page for a failure however late it comes (F261, F300)', async () => {
    const { session: on, tabs } = session(5000);
    tabs.failure = 'net::ERR_CONNECTION_REFUSED';
    await on.flow(
      { actions: [{ action: 'goto', url: site('/a') }], capture, timeout_ms: 20_000 },
      env,
      (event) => {
        if (event.type === 'step') {
          tabs.sendOn(site('/gone'), true, true);
        }
      },
    );
    expect(tabs.stops).toEqual([true]);
  });

  it('reads the last page of a flow only once Firefox shows which one it is (F300)', async () => {
    const gone = site('/gone');
    const { final } = await sentFrom((tab) => {
      tab.drops(gone, 'NS_ERROR_CONNECTION_REFUSED', 110);
    }, []);
    expect(final).toMatchObject({ final_url: gone, error: { code: 'navigation_failed' } });
  });

  it('gives a failure whose error page never comes two seconds, and then the page (F300)', async () => {
    const { ran, final } = await sentFrom(
      (tab) => {
        tab.failure = 'NS_ERROR_FAILURE';
        tab.sendOn(site('/kept'), true, true);
      },
      [{ action: 'wait_for', selector: 'p', timeout_ms: 5000 }],
    );
    expect(ran[0]).toMatchObject({ ok: true, error: null });
    expect(ran[0]?.duration_ms ?? 0).toBeGreaterThan(1500);
    expect(final).toMatchObject({ final_url: FF_PAGE, error: null });
  });

  it('names the address a step timed out on, not the one the page sent the tab to after it, still unanswered (F265)', async () => {
    const dead = site('/dead');
    const later = site('/later');
    for (const readsWait of [true, false]) {
      const { session: on, tabs } = session(300);
      tabs.readsWait = readsWait;
      const { failed, result } = await flowThen(
        on,
        [
          {
            action: 'goto',
            url: site(`/a?waits=${encodeURIComponent(dead)}${readsWait ? '' : '&reads'}`),
          },
          { action: 'wait_for', ms: 400 },
          { action: 'assert', text_contains: 'A page' },
        ],
        () => {
          tabs.sendOn(later);
        },
      );
      expect(failed, String(readsWait)).toMatch(/^timeout: the page the tab was sent to \(/);
      expect(failed).toContain(dead);
      // The timeout is booked where it ran out; the page's own error is
      // the later address's, which the tab still waits for.
      expect(result?.unanswered_url, String(readsWait)).toBe(dead);
      const unheard = result?.documents_unanswered.map((at) => result.documents[at]);
      expect(unheard, String(readsWait)).toEqual([dead, later]);
      expect(result?.error?.message).toContain(later);
    }
  });

  it('bounds a read outside a flow by the request’s time, across every navigation its page begins (F273)', async () => {
    const { session: on, tabs } = session(300);
    // The page sends the tab on anew before each navigation's time is
    // over: each one bounds the read anew, and only the request's own time
    // ends it, with the capture's reserve.
    const sending = setInterval(() => {
      tabs.sendOn(site('/dead'));
    }, 150);
    // Unbounded, the read would wait for as long as this goes on.
    const ends = setTimeout(() => {
      clearInterval(sending);
    }, 9000);
    try {
      const began = Date.now();
      const result = await navigate(on, site('/a'), { timeout_ms: 1000, dwell_ms: 400 });
      expect(result.error).toMatchObject({ code: 'timeout' });
      expect(Date.now() - began).toBeLessThan(1000 + CAPTURE_RESERVE_MS + 1500);
    } finally {
      clearInterval(sending);
      clearTimeout(ends);
    }
  }, 20_000);

  const consenting = {
    seed: REQUEST_SEED,
    dwell: 'fixed',
    wander: false,
    patience_ms: 100,
    consent: {
      answer: 'reject',
      sites: [],
      platforms: [
        {
          id: 'one',
          marker: [],
          shadow_host: null,
          dialog: ['#the-dialog'],
          reject: ['#no'],
          accept: ['#yes'],
          settings: [],
          panel: [],
          panel_reject: [],
          panel_save: [],
          choices: [],
        },
      ],
      text: null,
    },
  } as const satisfies NavigateRequest['behavior'];

  it('gives the reads of an answer to a consent dialog the time the navigation’s bounds count for it, past the patience (F89, F273)', async () => {
    const { driver, tabs } = scriptedDriver();
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const on = new PageSession({ ...parts, readLimitMs: 1500 });
    // The persona sees a dialog, and the page sends the tab on as its hand
    // first reads the page to answer it.
    const page = driver.page;
    const evaluate = page.evaluate.bind(page);
    let seen = false;
    Object.assign(page, {
      evaluate: (expression: string) => {
        if (expression.includes('#the-dialog')) {
          seen = true;
          const shown = { reject: true, accept: true, settings: false };
          return Promise.resolve({ platform: 'one', index: 0, marker: false, ...shown });
        }
        if (seen) {
          seen = false;
          tabs.sendOn(site('/dead'));
        }
        return evaluate(expression);
      },
    });
    const result = await navigate(on, site('/a'), { timeout_ms: 300, behavior: consenting });
    // The read limit ended the hand's read, not the patience.
    const waited = /did not answer within (\d+) ms/.exec(result.error?.message ?? '')?.[1];
    expect(result.error?.message).toContain('/dead');
    expect(Number(waited)).toBeGreaterThanOrEqual(1400);
  }, 20_000);

  it('ends a flow’s captures in time for its answer, with what was read and what is missing (F625)', async () => {
    const { driver, tabs } = scriptedDriver();
    // A picture that takes longer than the server leaves the flow.
    driver.screenshot = () => new Promise<never>(() => undefined);
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const on = new PageSession({ ...parts, flowCapturesMs: 500 });
    const events: FlowEvent[] = [];
    const picture = { format: 'png' as const, full_page: false };
    const began = Date.now();
    await on.flow(
      {
        timeout_ms: 1500,
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'extract', capture },
        ],
        capture: { ...capture, screenshot: picture },
      },
      env,
      (event) => events.push(event),
    );
    expect(Date.now() - began).toBeLessThan(READ_LIMIT_MS / 2);
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    expect(steps.map(({ ok }) => ok)).toEqual([true, true]);
    const final = events.flatMap((event) => (event.type === 'final' ? [event.result] : []))[0];
    expect(final).toMatchObject({
      status: 200,
      error: null,
      screenshot: null,
      missing: [{ what: 'screenshot', reason: 'timeout' }],
    });
    expect(final?.dom_html).toContain('A page');
    // The tab is left with its picture under way: the next request has another.
    const fresh = tabs.fresh;
    expect((await navigate(on, site('/b'))).error).toBeNull();
    expect(tabs.fresh).toBeGreaterThan(fresh);
  }, 40_000);

  it('waits for no answer to end only to say its protocol: a page that goes on loading is read at once (F620)', async () => {
    const { driver } = scriptedDriver();
    // Told only once the whole answer is there, which it never is.
    driver.protocolOf = () => new Promise<never>(() => undefined);
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const events: FlowEvent[] = [];
    const began = Date.now();
    await new PageSession(parts).flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'extract', capture },
          { action: 'extract', capture },
        ],
        capture,
      },
      env,
      (event) => events.push(event),
    );
    // Not the read limit's 10 s, three times.
    expect(Date.now() - began).toBeLessThan(READ_LIMIT_MS / 2);
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    expect(steps.map(({ ok }) => ok)).toEqual([true, true, true]);
    for (const { capture: read } of steps.slice(1)) {
      expect(read).toMatchObject({ status: 200, http_version: null, error: null, missing: [] });
    }
  }, 40_000);

  it('gives a page with no consent dialog none of that time: a stalled body costs what it does without the look (F89, F276)', async () => {
    const { driver } = scriptedDriver();
    driver.protocolOf = () => new Promise<never>(() => undefined);
    const { page } = driver;
    const evaluate = page.evaluate.bind(page);
    Object.assign(page, {
      evaluate: (expression: string) =>
        expression.includes('#the-dialog')
          ? Promise.resolve({ platform: null, index: -1, marker: false })
          : evaluate(expression),
    });
    const parts = { driver, personaSeed: PERSONA_SEED, selftestPages: [], log: silentLog };
    const on = new PageSession({ ...parts, readLimitMs: 3000 });
    const began = Date.now();
    const result = await navigate(on, site('/a'), { timeout_ms: 300, behavior: consenting });
    expect(result).toMatchObject({ status: 200, http_version: null });
    // Not the read limit's 3 s past its own time.
    expect(Date.now() - began).toBeLessThan(2000);
  }, 20_000);

  it('lets a read between requests wait for the next page as ever: a request’s time bounds no read once it is over (F273, review)', async () => {
    for (const kind of ['navigate', 'flow'] as const) {
      const { session: on, tabs } = session(1000);
      if (kind === 'navigate') {
        await navigate(on, site('/a'), { timeout_ms: 500 });
      } else {
        await flowOn(on, [{ action: 'goto', url: site('/a') }], 500);
      }
      // Past the request's time, and the capture's reserve after it.
      await sleep(CAPTURE_RESERVE_MS + 700);
      tabs.sendOn(site('/b'));
      const before = tabs.reads.length;
      await on.exportState({ origin: new URL(site('/a')).origin, include_storage: true });
      // The storage is asked for: the request over, nothing refuses it.
      expect(
        tabs.reads.slice(before).some((read) => read.what.includes('localStorage')),
        kind,
      ).toBe(true);
    }
  }, 30_000);

  it('marks no stuck renderer for a held read whose page came just as its time was up, before it was asked (F235, review)', async () => {
    // A read limit shorter than the hold's look: the read's time is up
    // before the hold sees that the page came.
    const { session: on, tabs } = session(5);
    tabs.readsWait = false;
    const dead = site('/dead');
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'assert', text_contains: 'A page', timeout_ms: 2000 },
        ],
        capture,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          tabs.sendOn(dead);
          setTimeout(() => {
            tabs.goes(dead);
          }, 1);
        }
      },
    );
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    const asserted = events.flatMap((event) => (event.type === 'step' ? [event] : []))[1];
    expect(asserted?.error ?? '').not.toContain('stuck');
    expect(final?.result.error?.message ?? '').not.toContain('stuck');
  });

  it('keeps the words of a step that failed before the document it waited for was out of time (review of #112)', async () => {
    const { session: on } = session(5000);
    const dead = site('/dead');
    const run = await flowOn(
      on,
      [
        { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}`) },
        { action: 'wait_for', url: '**/dead', timeout_ms: 300 },
      ],
      1500,
    );
    // Its own failure: a short wait for a page that may yet come.
    expect(run.steps[1]?.error).toMatch(/^the URL did not match \*\*\/dead within \d+ ms$/);
  });

  it('keeps the words of a step that failed while a navigation begun during it waited (review of #112)', async () => {
    const { session: on } = session(300);
    const dead = site('/dead');
    const run = await flowOn(on, [
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}&asks=300`) },
      { action: 'wait_for', url: '**/dead', timeout_ms: 1200 },
    ]);
    // The page's script sent the tab on after the step began: the step did
    // not wait on that navigation from its start.
    expect(run.steps[1]?.error).toMatch(/^the URL did not match \*\*\/dead within \d+ ms$/);
  });

  it('reports a flow whose time ran out while the tab waited for its document within that time (review of #112)', async () => {
    const { session: on } = session(10_000);
    const dead = site('/dead');
    const began = Date.now();
    const run = await flowOn(
      on,
      [
        { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}`) },
        // No time of its own: the step has what is left of the flow's.
        { action: 'wait_for', url: '**/dead' },
        { action: 'assert', text_contains: 'A page' },
      ],
      1500,
    );
    // Every step's event and the last page came, well within the server's
    // slack of 10 s past the flow's time: no read waited for the document
    // past it.
    expect(Date.now() - began).toBeLessThan(1500 + 2500);
    expect(run.steps).toHaveLength(2);
    // The flow's end is no end of the document's time: the step keeps its
    // own words (the second review of #112); the last page, which could not
    // be read by then, is the timeout of where the tab was sent.
    expect(run.steps[1]?.error).toMatch(/^the URL did not match/);
    expect(run.final?.result).toMatchObject({ error: { code: 'timeout' }, unanswered_url: dead });
  });

  it('counts the hops of one redirect chain as one wait, and asks a page that waits past its time nothing (review of #112)', async () => {
    const { session: on, tabs } = session(500);
    const dead = site('/dead');
    const evaluated: number[] = [];
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          // The address redirects to itself every 300 ms: each hop comes
          // before a read limit is over.
          { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}&hops=8&every=300`) },
          { action: 'extract', capture },
          { action: 'wait_for', ms: 400 },
          { action: 'extract', capture },
        ],
        capture,
      },
      env,
      (event) => {
        evaluated.push(tabs.evaluated);
        events.push(event);
      },
    );
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    expect(steps.map((step) => step.ok)).toEqual([true, true, true, true]);
    expect(steps[1]?.capture).toMatchObject({ error: { code: 'timeout' }, dom_html: null });
    // A hop came between the two reads: the second waits no limit again.
    expect(steps[3]?.capture).toMatchObject({ error: { code: 'timeout' }, dom_html: null });
    expect(steps[3]?.duration_ms).toBeLessThan(200);
    // Nor did it ask the page: Chrome would hold that question too.
    expect(evaluated[3]).toBe(evaluated[1]);
  });

  it('counts a redirect that came during a step from when its navigation was asked (the second review of #112)', async () => {
    const { session: on } = session(500);
    const dead = site('/dead');
    const run = await flowOn(on, [
      // The tab is sent on at once; the redirect comes 300 ms later, while
      // the next step waits.
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}&hops=1&every=300`) },
      { action: 'wait_for', url: '**/never', timeout_ms: 900 },
    ]);
    // The navigation was under way as the step began, a redirect's hop is
    // no new one, and its time was over when the step failed.
    expect(run.steps[1]?.error).toMatch(/^timeout: the page the tab was sent to \(/);
    expect(run.final?.result.unanswered_url).toBe(dead);
  });

  it('keeps the words of a step whose flow ran out before the document it waited for was out of time (the second review of #112)', async () => {
    const { session: on } = session(5000);
    const dead = site('/dead');
    const run = await flowOn(
      on,
      [
        { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}&asks=300`) },
        { action: 'wait_for', ms: 500 },
        // Under way when this step began, asked 5 s before its time is over:
        // the flow's end comes first.
        { action: 'wait_for', url: '**/never' },
      ],
      1500,
    );
    expect(run.steps[2]).toMatchObject({ ok: false });
    expect(run.steps[2]?.error ?? '').not.toMatch(/^timeout: /);
  });

  it('names the address a failed step was reported a timeout of, though its request failed before the last page (the second review of #112)', async () => {
    const { session: on, tabs } = session(500);
    const dead = site('/dead');
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}`) },
          { action: 'wait_for', url: '**/never', timeout_ms: 900 },
        ],
        capture,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && !event.ok) {
          // The request fails between the step and the last page: the
          // browser shows its own error page.
          tabs.breakOff();
        }
      },
    );
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    expect(steps[1]?.error).toMatch(/^timeout: /);
    expect(final?.result.unanswered_url).toBe(dead);
  });

  /** Runs a flow, and `then` right after its failed step is reported, before its last page is read. */
  const flowThen = async (
    on: PageSession,
    actions: FlowRequest['actions'],
    then: () => void,
  ): Promise<{ failed: string | null; result: PageResult | undefined }> => {
    const events: FlowEvent[] = [];
    await on.flow({ actions, capture }, env, (event) => {
      events.push(event);
      if (event.type === 'step' && !event.ok) {
        then();
      }
    });
    const failed = events.flatMap((event) =>
      event.type === 'step' && !event.ok ? [event] : [],
    )[0];
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    return { failed: failed?.error ?? null, result: final?.result };
  };

  it('names the address a refused read failed a step for, though its request failed before the last page (the third review of #112)', async () => {
    const { session: on, tabs } = session(300);
    const dead = site('/dead');
    const { failed, result } = await flowThen(
      on,
      [
        { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}`) },
        { action: 'wait_for', ms: 400 },
        { action: 'assert', text_contains: 'A page' },
      ],
      () => {
        tabs.breakOff();
      },
    );
    // The read's own timeout, which nothing was put in front of.
    expect(failed).toMatch(/^timeout: the page the tab was sent to \(/);
    expect(failed).not.toContain('; the step: ');
    expect(result?.unanswered_url).toBe(dead);
  });

  it('names the address a step was failed for though the page sent the tab elsewhere since, whatever came of that (the fourth review of #112)', async () => {
    const dead = site('/dead');
    const later = site('/later');
    for (const answers of [false, true]) {
      const { session: on, tabs } = session(300);
      const { failed, result } = await flowThen(
        on,
        [
          { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}`) },
          { action: 'wait_for', url: '**/never', timeout_ms: 600 },
        ],
        () => {
          tabs.breakOff();
          if (answers) {
            tabs.goes(later);
          } else {
            tabs.sendOn(later, true);
          }
        },
      );
      expect(failed).toContain(dead);
      // The page is the one the tab went to last, which the guard judges as
      // any; the timeout stays the silent address's.
      expect(result?.final_url).toBe(later);
      expect(result?.status ?? null).toBe(answers ? 200 : null);
      expect(result?.unanswered_url).toBe(dead);
      // It is that request's: the next one names nothing of it.
      const next = await navigate(on, site('/b'), { tab: 'job' });
      expect(next.unanswered_url).toBeNull();
    }
  });

  it('says of an address too long to name that it stands there, answered or not (the review of #141)', async () => {
    const long = site(`/long?${'x'.repeat(MAX_URL_LENGTH)}`);
    const words = `an address of more than ${String(MAX_URL_LENGTH)} characters`;
    // What the sidecar itself checks before it answers (`PageResultSchema`).
    const checked = (result: PageResult | undefined) => {
      expect(PageResultSchema.parse(result)).toEqual(result);
      expect([result?.unanswered_url, result?.documents_truncated]).toEqual([null, true]);
      return [result?.documents, result?.documents_unanswered];
    };
    // A file the browser saves: the tab stays on the page, which is read.
    const { session: on, tabs } = session(300);
    const stayed = navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    setTimeout(() => {
      tabs.reports('requestfailed', tabs.stalls(long));
      tabs.reports('download', { url: () => long });
    }, 50);
    const read = await stayed;
    expect(read.dom_html).not.toBeNull();
    expect(checked(read)).toEqual([[site('/a'), words, site('/a')], []]);
    // One that never answers, for a page and for a flow.
    const sentTo = (address: string) => {
      setTimeout(() => {
        tabs.sendOn(address);
      }, 50);
    };
    sentTo(long);
    const waits = await navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    expect(checked(waits)).toEqual([[site('/a'), words], [1]]);
    sentTo(long);
    const { final } = await flowOn(on, [
      { action: 'goto', url: site('/a') },
      { action: 'wait_for', ms: 200 },
    ]);
    expect(final?.result.error?.code).toBe('timeout');
    expect(checked(final?.result)).toEqual([[site('/a'), words], [1]]);
    // Its fragment is sent to nobody: one too long only with it is named.
    const short = site('/dead');
    sentTo(`${short}#${'x'.repeat(MAX_URL_LENGTH)}`);
    const named = await navigate(on, site('/a'), { wait: { until: 'load', extra_ms: 200 } });
    expect(PageResultSchema.parse(named)).toEqual(named);
    expect(named).toMatchObject({ unanswered_url: short, documents_unanswered: [1] });
  });

  it('says that a step waited for an address too long to name, wherever the tab went since (the review of #141)', async () => {
    const dead = site(`/dead?${'x'.repeat(MAX_URL_LENGTH)}`);
    const words = `an address of more than ${String(MAX_URL_LENGTH)} characters`;
    const start = site('/a');
    for (const pages of [1, 2 * MAX_PAGE_DOCUMENTS]) {
      const { session: on, tabs } = session(300);
      setTimeout(() => {
        tabs.sendOn(dead);
      }, 50);
      const { failed, result } = await flowThen(
        on,
        [
          { action: 'goto', url: start },
          { action: 'wait_for', ms: 200 },
          { action: 'wait_for', url: '**/never', timeout_ms: 600 },
        ],
        () => {
          tabs.breakOff();
          for (let page = 1; page <= pages; page += 1) {
            tabs.goes(site(`/p${String(page)}`));
          }
        },
      );
      expect(failed).toMatch(/^timeout: /);
      expect(PageResultSchema.parse(result)).toEqual(result);
      expect(result).toMatchObject({ unanswered_url: null, documents_truncated: true });
      const documents = result?.documents ?? [];
      expect(documents).toHaveLength(Math.min(pages + 2, MAX_PAGE_DOCUMENTS));
      expect(documents[0]).toBe(start);
      expect(documents.slice(-2)).toEqual([words, site(`/p${String(pages)}`)]);
      expect(result?.documents_unanswered).toEqual([documents.length - 2]);
    }
  });

  it('goes on waiting for a navigation when another one is answered (the fourth review of #112)', async () => {
    const { session: on, tabs } = session(300);
    const dead = site('/dead');
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'wait_for', ms: 400 },
          { action: 'assert', text_contains: 'A page' },
        ],
        capture,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          tabs.sendOn(dead);
          // The answer of a navigation before it, which came late.
          tabs.answers(site('/earlier'));
        }
      },
    );
    const steps = events.flatMap((event) => (event.type === 'step' ? [event] : []));
    expect(steps[2]?.error).toMatch(/^timeout: the page the tab was sent to \(/);
    expect(steps[2]?.error).toContain(dead);
  });

  it('takes no navigation of the page before for the load of a typed address that is broken off (the fourth review of #112)', async () => {
    const { driver, tabs } = scriptedDriver();
    const dead = site('/dead');
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 200,
    });
    const goto = driver.page.goto.bind(driver.page);
    Object.assign(driver.page, {
      goto: (url: string, options: Parameters<typeof goto>[1]) => {
        if (url.includes('lost')) {
          // The page before sends the tab on before the load's own request,
          // and the browser breaks the load off.
          tabs.sendOn(dead);
          return Promise.reject(new Error('page.goto: net::ERR_ABORTED'));
        }
        return goto(url, options);
      },
    });
    expect((await navigate(on, site('/a'), { tab: 'job' })).error).toBeNull();
    const lost = await navigate(on, site('/lost'), { tab: 'job' });
    expect(lost.error?.code).toBe('aborted');
    // The tab still waits for where the page before sent it: the next
    // request takes a fresh one.
    const next = await navigate(on, site('/b'), { tab: 'job' });
    expect(next.error).toBeNull();
    expect(tabs.fresh).toBe(1);
  });

  it('reads the page of a redirect Chrome does not follow (the third review of #112)', async () => {
    for (const status of ['302', '300', '304', '305']) {
      const { session: on } = session(200);
      const run = await flowOn(on, [
        {
          action: 'goto',
          url: site(`/a?waits=${encodeURIComponent(site('/nowhere'))}&nofollow=${status}`),
        },
        { action: 'wait_for', ms: 400 },
        { action: 'extract', capture },
      ]);
      expect(
        run.steps.map((step) => step.error),
        status,
      ).toEqual([null, null, null]);
      expect(run.steps[2]?.capture, status).toMatchObject({ error: null, title: 'Where it went' });
      expect(run.final?.result.error, status).toBeNull();
      // Where its `Location` points was never asked.
      expect(run.final?.result.unanswered_url, status).toBeNull();
    }
  });

  it('knows a page whose status no browser follows as the one a pending redirect left (the fourth review of #112)', async () => {
    const { session: on } = session(5000);
    const later = site('/silent');
    const run = await flowOn(on, [
      { action: 'goto', url: site('/a') },
      {
        action: 'goto',
        url: site(`/b?waits=${encodeURIComponent(site('/choices'))}&nofollow=300`),
      },
      { action: 'wait_for', ms: 100 },
      { action: 'goto', url: site(`/r?pending=${encodeURIComponent(later)}`), timeout_ms: 1000 },
    ]);
    expect(run.final?.result.unanswered_url).toBe(later);
  });

  it('goes on waiting for a navigation the page before began while a goto was answered with no page (the third review of #112)', async () => {
    const { session: on } = session(200);
    const dead = site('/dead');
    const run = await flowOn(on, [
      { action: 'goto', url: site('/a') },
      { action: 'goto', url: site(`/nocontent?sendson=${encodeURIComponent(dead)}`) },
      { action: 'assert', text_contains: 'A page' },
    ]);
    const failed = run.steps[2]?.error ?? '';
    expect(failed).toMatch(/^timeout: the page the tab was sent to \(/);
    expect(failed).toContain(dead);
    expect(failed).not.toContain('renderer is stuck');
  });

  it('bounds a screenshot under way anew from when a navigation begins (the third review of #112)', async () => {
    const { driver, tabs } = scriptedDriver();
    const dead = site('/dead');
    let began = 0;
    Object.assign(driver, {
      screenshot: () => {
        began = Date.now();
        setTimeout(() => {
          tabs.sendOn(dead);
        }, 100);
        return new Promise<never>(() => undefined);
      },
    });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 1000,
    });
    const shot = await navigate(on, site('/a'), {
      capture: { ...capture, screenshot: { full_page: true, format: 'png' } },
    });
    const took = Date.now() - began;
    // A screenshot alone has two limits, 2 s; the navigation has one from
    // when it was asked.
    expect(took).toBeGreaterThanOrEqual(1000);
    expect(took).toBeLessThan(1700);
    expect(shot.error).toMatchObject({ code: 'timeout' });
    expect(shot.error?.message).toContain(dead);
  });

  it('describes a redirect’s hop from what the driver reported while no read is answered (the third review of #112)', async () => {
    const { session: on, tabs } = session(200);
    const start = site(`/a?strayvia=${encodeURIComponent(site('/there'))}`);
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: start },
          { action: 'wait_for', ms: 400 },
          { action: 'assert', text_contains: 'A page' },
        ],
        capture,
      },
      env,
      (event) => {
        events.push(event);
        if (event.type === 'step' && event.index === 0) {
          tabs.sendOn(site('/dead'));
        }
      },
    );
    const final = events.flatMap((event) => (event.type === 'final' ? [event] : []))[0];
    expect(final?.result.error).toMatchObject({ code: 'timeout' });
    expect(final?.result.redirects).toEqual([
      { url: start, status: 302, location: site('/there') },
    ]);
  });

  it('gives a named tab whose page sent it on meanwhile a fresh tab for the next request (the second review of #112)', async () => {
    const { session: on, tabs } = session(5000);
    const dead = site('/dead');
    // The page's script sends the tab on once it was read: the navigation
    // is under way, its time not over, as the next request comes.
    const first = await navigate(on, site(`/a?waits=${encodeURIComponent(dead)}&asks=200`), {
      tab: 'job',
    });
    expect(first.error).toBeNull();
    await new Promise((resolve) => setTimeout(resolve, 300));
    const next = await navigate(on, site('/b'), { tab: 'job' });
    expect(tabs.fresh).toBe(1);
    expect(next.error).toBeNull();
    expect(next.unanswered_url).toBeNull();
  });

  it('reports a page whose document came while it was captured as unread all the same (review of #112)', async () => {
    const { session: on } = session(300);
    const dead = site('/dead');
    const run = await flowOn(on, [
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}&commits=onheaders`) },
      { action: 'assert', text_contains: 'A page' },
    ]);
    expect(run.steps[1]?.error).toMatch(/^timeout: /);
    // The document came while the last page was captured: nothing of it was
    // read, and the capture says why.
    expect(run.final?.result).toMatchObject({ error: { code: 'timeout' }, dom_html: null });
  });

  it('waits on through the page changing its own address, and through a download of another (review of #112)', async () => {
    const { session: on } = session(300);
    const dead = site('/dead');
    for (const change of ['relabels=50', 'downloads=50']) {
      const run = await flowOn(on, [
        { action: 'goto', url: site(`/a?waits=${encodeURIComponent(dead)}&${change}`) },
        { action: 'wait_for', ms: 150 },
        { action: 'assert', text_contains: 'A page' },
      ]);
      const failed = run.steps[2]?.error ?? '';
      expect(failed).toMatch(/^timeout: /);
      expect(failed).not.toContain('renderer is stuck');
    }
  });

  it('waits for nothing once the document’s request finished with no response reported (review of #112)', async () => {
    const { session: on } = session(200);
    const run = await flowOn(on, [
      {
        action: 'goto',
        url: site(`/stuck-page?waits=${encodeURIComponent(site('/gone'))}&finishes=20`),
      },
      { action: 'wait_for', ms: 60 },
      { action: 'assert', selector: 'p' },
    ]);
    expect(run.steps[2]?.error).toContain('renderer is stuck');
  });

  it('gives the next request a fresh tab when the tab waits for a document out of time, its name or not (review of #112)', async () => {
    const { session: on, tabs } = session(300);
    const dead = site('/dead');
    const waiting = await navigate(on, site(`/a?waits=${encodeURIComponent(dead)}`), {
      tab: 'job',
    });
    expect(waiting.error).toMatchObject({ code: 'timeout' });
    const next = await navigate(on, site('/b'), { tab: 'job' });
    expect(tabs.fresh).toBe(1);
    expect(next.error).toBeNull();
  });

  it('takes a page whose reads go unanswered on Firefox for a stuck one, a navigation under way or not (review of #112)', async () => {
    const { session: on, tabs } = session(300);
    tabs.readsWait = false;
    const run = await flowOn(on, [
      { action: 'goto', url: site(`/a?waits=${encodeURIComponent(site('/dead'))}`) },
      { action: 'wait_for', ms: 20 },
      { action: 'assert', text_contains: 'A page' },
    ]);
    // A read that holds for the page the tab was sent to is not asked
    // while the tab waits for it (F235); a read of the session's own that
    // does not hold is asked of the page before, which never answers it.
    expect(run.final?.result.error?.message).toContain('renderer is stuck');
  });
});

describe('the load a request leaves behind in its tab (F261)', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-stop-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
  const session = (readLimitMs = 300) => {
    const { driver, tabs } = scriptedDriver();
    const warned: string[] = [];
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: { ...silentLog, warn: (_fields: unknown, message: string) => warned.push(message) },
      readLimitMs,
    });
    return { on, tabs, warned };
  };
  const navigate = (on: PageSession, url: string) =>
    on.navigate({ url, wait: { until: 'load' }, capture, tab: 'job' }, env);
  const waiting = site(`/a?waits=${encodeURIComponent(site('/dead'))}`);

  it('is stopped once the request was read, where its document never came', async () => {
    const { on, tabs } = session();
    let readBefore = -1;
    tabs.stop = () => {
      readBefore = tabs.reads.length;
      return Promise.resolve();
    };
    const result = await navigate(on, waiting);
    expect(result).toMatchObject({
      error: { code: 'timeout' },
      unanswered_url: site('/dead'),
      documents_unanswered: [1],
    });
    expect(tabs.stops).toEqual([false]);
    expect(readBefore).toBe(tabs.reads.length);
    // What it was asked for by name is gone with it: the next request of
    // the tab's name gets a fresh one, as before there was a stop.
    expect((await navigate(on, site('/b'))).error).toBeNull();
    expect(tabs.fresh).toBe(1);
    expect(tabs.stops).toEqual([false]);
  });

  it('is stopped at once, also while a tab its page opened does not close (F280)', async () => {
    const { driver, tabs } = scriptedDriver();
    let closing = false;
    let closed = false;
    let stoppedWhile: boolean | null = null;
    driver.closeOtherTabs = async () => {
      // As the request ends, a tab that takes its time.
      if (closing) {
        await sleep(400);
        closed = true;
      }
    };
    tabs.stop = () => {
      stoppedWhile = !closed;
      return Promise.resolve();
    };
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 300,
    });
    const asks = navigate(on, waiting);
    await sleep(20);
    closing = true;
    await asks;
    expect([stoppedWhile, closed]).toEqual([true, true]);
  });

  it('is stopped with the request where its own load ran out of time, though younger than a read’s limit', async () => {
    const { on, tabs } = session();
    const request = { wait: { until: 'load' as const }, capture, tab: 'job', timeout_ms: 20 };
    const result = await on.navigate({ ...request, url: site('/unanswered') }, env);
    expect(result.error?.code).toBe('timeout');
    expect(tabs.stops).toEqual([false]);
  });

  it('is stopped so where it was answered, and nothing of the page came to the tab', async () => {
    const { on, tabs } = session(100);
    tabs.readsWait = false;
    await navigate(on, site('/a'));
    const result = await navigate(on, site('/b?stays=stalls'));
    expect(result).toMatchObject({ status: 200, error: { code: 'timeout' } });
    expect(tabs.stops).toEqual([false]);
  });

  it('waits for what the driver tells only of a whole body no longer than the request’s time, and marks no stuck page for it (F276)', async () => {
    const { on, tabs } = session(2000);
    tabs.readsWait = false;
    const began = Date.now();
    const result = await on.navigate(
      {
        url: site('/b?stays=stalls'),
        wait: { until: 'load' },
        capture: { ...capture, raw: true },
        timeout_ms: 100,
      },
      env,
    );
    // Not the read limit's 2 s past it.
    expect(Date.now() - began).toBeLessThan(1500);
    expect(result).toMatchObject({ status: 200, error: { code: 'timeout' }, http_version: null });
    expect(result.error?.message ?? '').not.toContain('renderer is stuck');
  });

  it('is left alone where all of its page is there, though it is shown only after the request', async () => {
    const { on, tabs } = session(2000);
    tabs.readsWait = false;
    // Its body is waited for, and there as the request ends.
    const result = await on.navigate(
      {
        url: site('/b?stays=stalls&wholeafter=50'),
        wait: { until: 'load' },
        capture: { ...capture, raw: true },
        tab: 'job',
      },
      env,
    );
    expect(result).toMatchObject({ status: 200, error: { code: 'timeout' } });
    expect(tabs.stops).toEqual([]);
  });

  it('is left alone where its page came, though its time ran out as it loaded', async () => {
    const { on, tabs } = session(100);
    const result = await navigate(on, site('/b?stays=came'));
    expect(result).toMatchObject({ title: 'A page', error: { code: 'timeout' } });
    // A page that came and whose script never yields is one too.
    expect((await navigate(on, site('/b?stays=came&stuck'))).error?.code).toBe('timeout');
    expect(tabs.stops).toEqual([]);
  });

  /** Runs a flow, and has the tab do something as each of its steps is reported. */
  const flow = async (
    on: PageSession,
    steps: readonly (readonly [FlowRequest['actions'][number], (() => void)?])[],
    signal?: AbortSignal,
  ) => {
    const actions = steps.map(([action]) => action);
    let step = 0;
    await on.flow({ actions, capture }, { ...env, ...(signal && { signal }) }, (event) => {
      if (event.type === 'step') {
        steps[step]?.[1]?.();
        step += 1;
      }
    });
  };
  const rest = { action: 'wait_for', ms: 5 } as const;
  const toPage = { action: 'goto', url: site('/a') } as const;
  const firefox = () => {
    const given = session(100);
    given.tabs.readsWait = false;
    return given;
  };

  it('is stopped so in a flow, whose final look finds the page before it or a blank tab', async () => {
    const stalled = { action: 'goto', url: site('/b?stays=stalls') } as const;
    for (const steps of [[[toPage], [stalled]], [[stalled]]] as const) {
      const { on, tabs } = firefox();
      await flow(on, steps);
      expect([steps.length, tabs.stops]).toEqual([steps.length, [false]]);
    }
  });

  it('is stopped so where the flow’s caller left before anything was read of it', async () => {
    const { on, tabs } = firefox();
    const left = new AbortController();
    const leaves = () => {
      tabs.stalls(site('/b'));
      left.abort();
    };
    await flow(on, [[toPage, leaves], [rest]], left.signal);
    expect(tabs.stops).toEqual([false]);
    // The next flow's caller leaves before it goes anywhere.
    const gone = new AbortController();
    const goes = () => {
      gone.abort();
    };
    await flow(on, [[rest, goes], [rest]], gone.signal);
    expect([tabs.fresh, tabs.stops]).toEqual([1, [false]]);
  });

  it('is told from a page that came, or that comes no more, however the page hangs later', async () => {
    const ended: Record<string, (tabs: Tabs) => void> = {
      'under another fragment': (tabs) => {
        tabs.goes(site('/b'), site('/b#part'));
      },
      'a file': (tabs) => {
        tabs.stalls(site('/file.zip'));
        tabs.reports('download', { url: () => site('/file.zip') });
      },
      'to its end': (tabs) => {
        tabs.reports('requestfinished', tabs.stalls(site('/b')));
      },
      'broken off': (tabs) => {
        tabs.failure = 'NS_BINDING_ABORTED';
        tabs.reports('requestfailed', tabs.stalls(site('/b')));
      },
      'an answer with no page': (tabs) => {
        tabs.stalls(site('/b'));
        tabs.stalls(site('/nothing'), 204);
      },
    };
    for (const [how, ends] of Object.entries(ended)) {
      const { on, tabs } = firefox();
      const hangs = () => {
        ends(tabs);
        tabs.hang();
      };
      await flow(on, [[toPage, hangs]]);
      expect([how, tabs.stops]).toEqual([how, []]);
    }
    // A typed page that hangs as it loads, and went to such an answer.
    const { on, tabs } = firefox();
    setTimeout(() => {
      tabs.stalls(site('/nothing'), 204);
    }, 20);
    await navigate(on, site('/b?stuck'));
    expect(tabs.stops).toEqual([]);
  });

  it('is stopped so where its address was loaded before in the flow', async () => {
    const { on, tabs } = firefox();
    const url = site('/b?stays=stalls');
    const shows = () => {
      tabs.goes(url);
    };
    await flow(on, [[toPage, shows], [{ action: 'goto', url }]]);
    expect(tabs.stops).toEqual([false]);
  });

  it('is let arrive while it is young, answered or not, though a page before it hung', async () => {
    const limit = 1000;
    const { on, tabs } = session(limit);
    tabs.readsWait = false;
    const submits = () => {
      // A form that posts to its own address.
      tabs.stalls(site('/a'));
    };
    await flow(on, [
      [toPage, tabs.hang],
      [{ action: 'screenshot', options: { full_page: false, format: 'png' } }, submits],
    ]);
    expect(tabs.stops).toEqual([]);
    await sleep(limit + 500);
    expect(tabs.stops).toEqual([false]);
  });

  it('is stopped so where it is a self-test’s page that was answered', async () => {
    const { on, tabs } = session(2000);
    tabs.readsWait = false;
    const pages = [{ id: 'stalls', url: site('/b?stays=stalls'), kind: 'probe' }];
    await on.selftest({ pages, settle_ms: 0, timeout_ms: 20 } as never, env);
    expect(tabs.stops).toEqual([false]);
  }, 20_000);

  it('is stopped so where Firefox asked again after its proxy’s challenge, on a self-test’s later page too', async () => {
    const { on, tabs } = session(2000);
    const pages = ['/a', '/unanswered?challenged'].map((address, index) => ({
      id: String(index),
      url: site(address),
      kind: 'probe',
    }));
    // Its second try comes after a pause.
    await on.selftest({ pages, settle_ms: 0, timeout_ms: 20 } as never, env);
    expect(tabs.stops).toEqual([false]);
  }, 20_000);

  // Firefox's tab answers its reads meanwhile, so its request is over while
  // what the page began is still young: for 2 s here, which no stall of the
  // machine uses up before the request, a few milliseconds' work, is over.
  const YOUNG_MS = 2000;
  const PAST_ITS_TIME_MS = YOUNG_MS + 500;
  const young = () => {
    const given = session(YOUNG_MS);
    given.tabs.readsWait = false;
    return given;
  };

  it('goes on while it is young, and is stopped once its time is over', async () => {
    const { on, tabs } = young();
    const timers = vi.spyOn(globalThis, 'setTimeout');
    await navigate(on, `${waiting}&reads`);
    expect(tabs.stops).toEqual([]);
    // The stop to come keeps no process alive.
    const kept = timers.mock.results.map((made) => (made.value as NodeJS.Timeout).hasRef());
    timers.mockRestore();
    expect(kept).toContain(false);
    await sleep(PAST_ITS_TIME_MS);
    expect(tabs.stops).toEqual([false]);
    expect((await navigate(on, site('/b'))).error).toBeNull();
    expect(tabs.fresh).toBe(0);
  });

  it('is stopped with a navigation or a self-test whose caller hung up, though it is young (F277)', async () => {
    for (const how of ['navigate', 'selftest'] as const) {
      const { on, tabs } = young();
      const caller = new AbortController();
      const gone = { ...env, signal: caller.signal };
      if (how === 'navigate') {
        const asked = on.navigate(
          { url: `${waiting}&reads`, wait: { until: 'load' }, capture, tab: 'job' },
          gone,
        );
        caller.abort();
        await asked;
      } else {
        const pages = [{ id: 'sent', url: `${waiting}&reads`, kind: 'probe' }];
        const asked = on.selftest({ pages, settle_ms: 0, timeout_ms: 1000 } as never, gone);
        caller.abort();
        await asked;
      }
      // At once, not when its time is over.
      expect(tabs.stops, how).toEqual([false]);
    }
  });

  it('is let arrive while it is young', async () => {
    const { on, tabs } = young();
    await navigate(on, `${waiting}&reads&answers=1000`);
    await sleep(PAST_ITS_TIME_MS);
    expect(tabs.stops).toEqual([]);
  });

  it('is stopped as it fails, once the request is over', async () => {
    const { on, tabs } = young();
    tabs.failure = 'net::ERR_CONNECTION_RESET';
    await navigate(on, `${waiting}&reads&breaks=1000`);
    expect(tabs.stops).toEqual([]);
    await sleep(1500);
    // The page Chrome shows for it would ask again, whoever waits.
    expect(tabs.stops).toEqual([true]);
  });

  it('is stopped where the page begins it once the request is over', async () => {
    const { on, tabs } = young();
    await navigate(on, site('/a'));
    tabs.sendOn(site('/dead'));
    expect(tabs.stops).toEqual([]);
    await sleep(PAST_ITS_TIME_MS);
    expect(tabs.stops).toEqual([false]);
    tabs.failure = 'net::ERR_CONNECTION_RESET';
    tabs.sendOn(site('/dead'), true);
    expect(tabs.stops).toEqual([false, true]);
  });

  it('is stopped in no tab of a later request', async () => {
    const { on, tabs } = young();
    await navigate(on, `${waiting}&reads`);
    // The next request has the same tab when that load's time is over,
    // and its own load, which would be told from that one, is asked for later.
    const next = site(`/b?askslate=${String(PAST_ITS_TIME_MS)}`);
    expect((await navigate(on, next)).error).toBeNull();
    expect(tabs.fresh).toBe(0);
    expect(tabs.stops).toEqual([]);
  });

  it('is stopped in no context that was closed', async () => {
    const { on, tabs } = young();
    await navigate(on, `${waiting}&reads`);
    await on.close();
    await sleep(PAST_ITS_TIME_MS);
    expect(tabs.stops).toEqual([]);
  });

  it('holds the next request until a stop under way has ended', async () => {
    const { on, tabs } = young();
    let end: () => void = () => undefined;
    tabs.stop = () =>
      new Promise((resolve) => {
        end = resolve;
      });
    await navigate(on, `${waiting}&reads`);
    // As it begins: it has 1 s.
    await vi.waitFor(() => {
      expect(tabs.stops).toEqual([false]);
    }, PAST_ITS_TIME_MS);
    const read = tabs.reads.length;
    const next = navigate(on, site('/b'));
    await sleep(50);
    expect(tabs.reads.length).toBe(read);
    end();
    expect((await next).error).toBeNull();
    expect(tabs.fresh).toBe(0);
  });

  it('is stopped where it failed and the browser shows its own page', async () => {
    const { on, tabs } = session();
    const failed = await navigate(on, site('/chrome403'));
    expect(failed.error).toMatchObject({ code: 'navigation_failed' });
    expect(tabs.stops).toEqual([true]);
    expect((await navigate(on, site('/b'))).error).toBeNull();
    expect(tabs.fresh).toBe(0);
    expect(tabs.stops).toEqual([true]);
  });

  it('is stopped at once where it is Chrome’s own next try of a load that failed', async () => {
    const { on, tabs } = young();
    tabs.failure = 'net::ERR_CONNECTION_RESET';
    // The flow's end meets one on its way.
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'wait_for', ms: 20 },
        ],
        capture,
      },
      env,
      (event) => {
        if (event.type === 'step' && event.action === 'wait_for') {
          tabs.sendOn(site('/dead'), true);
          tabs.sendOn(site('/dead'));
        }
      },
    );
    expect(tabs.stops).toEqual([false]);
    // And one that begins all the same once the request is over.
    tabs.sendOn(site('/dead'));
    expect(tabs.stops).toEqual([false, false]);
  });

  it('is stopped where it failed, the browser’s own page still to come', async () => {
    const { on, tabs } = session();
    tabs.failure = 'net::ERR_CONNECTION_RESET';
    await navigate(on, `${waiting}&breaks=20`);
    expect(tabs.stops).toEqual([true]);
    // Broken off by the browser, it leads to no page: the one shown stays.
    for (const text of ['net::ERR_ABORTED', 'NS_BINDING_ABORTED']) {
      const { on: other, tabs: others } = session();
      others.failure = text;
      await navigate(other, `${waiting}&breaks=20`);
      expect(others.stops).toEqual([]);
    }
  });

  it('is none where a page came, or an answer that shows none', async () => {
    for (const address of ['/a', '/nocontent', '/unkept', '/saves-file', '/ffrefused']) {
      const { on, tabs } = session();
      await navigate(on, site(address));
      expect([address, tabs.stops]).toEqual([address, []]);
    }
  });

  it('is stopped as a flow ends, after the last read of its final page', async () => {
    const { on, tabs } = session();
    let readBefore = -1;
    tabs.stop = () => {
      readBefore = tabs.reads.length;
      return Promise.resolve();
    };
    const events: FlowEvent[] = [];
    const actions: FlowRequest['actions'] = [
      { action: 'goto', url: waiting },
      { action: 'wait_for', ms: 20 },
    ];
    await on.flow({ actions, capture }, env, (event) => events.push(event));
    expect(events.at(-1)).toMatchObject({
      type: 'final',
      result: { unanswered_url: site('/dead') },
    });
    expect(tabs.stops).toEqual([false]);
    expect(readBefore).toBe(tabs.reads.length);
  });

  it('is stopped at once where the flow’s caller left, however young it is', async () => {
    const { on, tabs } = young();
    const left = new AbortController();
    const events: FlowEvent[] = [];
    await on.flow(
      {
        actions: [
          { action: 'goto', url: `${waiting}&reads` },
          { action: 'wait_for', ms: 20 },
          { action: 'wait_for', ms: 20 },
        ],
        capture,
      },
      { ...env, signal: left.signal },
      (event) => {
        events.push(event);
        left.abort();
      },
    );
    // The flow saw it before its next step, and reads no final page.
    expect(events.map((event) => event.type)).toEqual(['step']);
    expect(tabs.stops).toEqual([false]);
  });

  it('is stopped as a self-test ends', async () => {
    const { on, tabs } = session();
    await on.selftest(
      { pages: [{ id: 'sent-on', url: waiting, kind: 'probe' }], settle_ms: 0 } as never,
      env,
    );
    expect(tabs.stops).toEqual([false]);
  });

  it('costs the tab and never the request where the browser does not stop it', async () => {
    for (const stop of [
      () => Promise.reject(new Error('no such target')),
      () => new Promise<void>(() => undefined),
    ]) {
      const { on, tabs, warned } = session();
      tabs.stop = stop;
      const began = Date.now();
      const failed = await navigate(on, site('/chrome403'));
      expect(failed).toMatchObject({ error: { code: 'navigation_failed' } });
      expect(Date.now() - began).toBeLessThan(3000);
      expect(warned).toEqual(['the load a request left behind could not be stopped']);
      // A stop that comes late finds its own tab, never the next request's.
      tabs.stop = () => Promise.resolve();
      expect((await navigate(on, site('/b'))).error).toBeNull();
      expect(tabs.fresh).toBe(1);
    }
  });
});

describe('a tab a page opened whose site has not answered (F280)', () => {
  it('is closed as its request ends, and at once where it opens after that', async () => {
    const { driver, tabs } = scriptedDriver();
    const closed: string[] = [];
    let when = 'before';
    driver.closeOtherTabs = () => {
      closed.push(when);
      return Promise.resolve();
    };
    let opens: (pending?: boolean) => void = () => undefined;
    driver.onOpenedTab = (listener) => {
      opens = listener;
    };
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    const env: OperationEnv = {
      artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-pending-unused')),
      defaultArtifactPrefix: 'sidecar/test',
    };
    const capture = {
      dom: true,
      raw: false,
      xhr: null,
      console: false,
      screenshot: null,
      pdf: null,
    };
    // A request closes what another left before it begins, and its own as it ends.
    const asks = on.navigate(
      { url: site('/a?askslate=50'), wait: { until: 'load' }, capture },
      env,
    );
    await sleep(20);
    when = 'while it runs';
    opens(true);
    await sleep(5);
    when = 'as it ends';
    expect((await asks).error).toBeNull();
    // No persona scrolls or clicks into it meanwhile.
    expect(closed).toEqual(['before', 'while it runs', 'as it ends']);
    when = 'after it';
    opens(true);
    expect(closed.at(-1)).toBe('after it');
    // One its site answered is closed at once, as ever (F184).
    when = 'answered';
    opens();
    expect(closed.slice(3)).toEqual(['after it', 'answered']);
    // A flow's is the flow's until it ends: the flow's page stays as it is.
    closed.length = 0;
    when = 'flow';
    await on.flow({ actions: [{ action: 'goto', url: site('/b') }], capture }, env, (event) => {
      if (event.type === 'step') {
        opens(true);
        when = 'flow ends';
      }
    });
    expect([closed[0], new Set(closed.slice(1)), tabs.fronts]).toEqual([
      'flow',
      new Set(['flow ends']),
      0,
    ]);
  });
});

describe('a visit whose page does more than close its consent dialog on the answer (F338, F339)', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-answer-leads-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
  const seed = 'b'.repeat(64);
  const options = {
    answer: 'reject',
    sites: [],
    platforms: [
      {
        id: 'one',
        marker: [],
        shadow_host: null,
        dialog: ['#the-dialog'],
        reject: ['#no'],
        accept: ['#yes'],
        settings: [],
        panel: [],
        panel_reject: [],
        panel_save: [],
        choices: [],
      },
    ],
    text: null,
  } as const satisfies NonNullable<NavigateRequest['behavior']>['consent'];
  type Entry = NonNullable<NonNullable<NavigateRequest['behavior']>['entry']>;
  const { hostname } = new URL(site('/a'));
  const theDialog = { host: null, selectors: ['#the-dialog'], area: true } as const;
  const reads = {
    look: consentLookExpression(options, hostname),
    control: consentBoxExpression({ host: null, selectors: ['#no'] }, hostname),
    dialog: consentShownExpression(theDialog, hostname),
  };
  /**
   * A page of some height with a consent dialog, whose answer has `pressed`
   * run, and what came of it in order: the hand's input, `front` as the
   * persona goes back to the page, `close` as the other tabs are closed.
   */
  const rig = (pressed: () => void) => {
    const { driver, tabs } = scriptedDriver();
    const done: { what: string; at: number }[] = [];
    const note = (what: string) => {
      done.push({ what, at: Date.now() });
      return Promise.resolve();
    };
    let report: (pending?: boolean) => void = () => undefined;
    const listens = driver.onOpenedTab.bind(driver);
    driver.onOpenedTab = (listener) => {
      report = listener;
      listens(listener);
    };
    const front = driver.front.bind(driver);
    driver.front = async () => {
      await note('front');
      await front();
    };
    driver.closeOtherTabs = async () => {
      await note('close');
      tabs.focused = true;
      for (const tab of driver.otherTabs()) {
        await driver.closeTab?.(tab);
      }
    };
    /** The browser's window to choose a file in, as Firefox's context tells of it. */
    const file = { open: false, closes: true, keys: false };
    const dialog: NonNullable<SessionDriver['dialog']> = {
      name: 'the window to choose a file in',
      open: () => file.open,
      giveKeys: () => {
        file.keys = true;
        return Promise.resolve(true);
      },
      takeKeys: () => {
        file.keys = false;
        return Promise.resolve();
      },
    };
    Object.assign(driver, { dialog, withheld: () => Promise.resolve(file.open) });
    let pointer = { x: 960, y: 540 };
    let scrollY = 0;
    let presses = 0;
    let shows = true;
    const quiet = () => Promise.resolve();
    const device: InputDevice = {
      screen: { width: 1920, height: 1080 },
      pointerPosition: () => Promise.resolve(pointer),
      pointerMove: (x, y) => {
        pointer = { x, y };
        return note('move');
      },
      buttonDown: () => {
        shows = false;
        presses += 1;
        const pressing = note('press');
        pressed();
        return pressing;
      },
      buttonUp: quiet,
      wheelNotch: (direction) => {
        scrollY += direction === 'down' ? 114 : -114;
        return note(`wheel ${direction}`);
      },
      levelsOf: () => ({
        shift: false,
        altGr: false,
        onLayout: true,
        keycode: null,
        compose: null,
      }),
      prepare: () => Promise.resolve({ characters: [] }),
      unprepare: quiet,
      keyDown: (key) => {
        file.open &&= !(file.keys && file.closes);
        return note(`${key}${file.keys ? '' : ' to the page'}`);
      },
      keyUp: quiet,
      flush: quiet,
      close: quiet,
    };
    driver.openInput = () => Promise.resolve(device);
    // Run as the persona reads the words of a page it has scrolled.
    const on: { words: () => void } = { words: () => undefined };
    const { page } = driver;
    const evaluate = page.evaluate.bind(page);
    Object.assign(page, {
      evaluate: (expression: string) => {
        if (expression === reads.look) {
          const none = { platform: null, index: -1, reject: false, accept: false };
          const one = { platform: 'one', index: 0, reject: true, accept: true };
          return Promise.resolve({ ...(shows ? one : none), marker: false, settings: false });
        }
        if (expression === reads.control) {
          return Promise.resolve({ x: 600, y: 600, width: 120, height: 40 });
        }
        if (expression === reads.dialog) {
          return Promise.resolve(shows);
        }
        if (expression === READ_SHOWN) {
          // A click of an entry leads to another document.
          return Promise.resolve({ from: page.url(), born: presses });
        }
        if (expression === READ_ADDRESS) {
          return Promise.resolve(page.url());
        }
        if (expression.includes('const here = (anchor)')) {
          return Promise.resolve({ x: 600, y: 300, width: 120, height: 40 });
        }
        if (expression.includes('iw: innerWidth')) {
          return Promise.resolve({ iw: 1200, ih: 800, ow: 1200, oh: 885, sy: scrollY, sh: 4000 });
        }
        if (expression.includes('const page = boxOfPage()')) {
          return Promise.resolve([]);
        }
        if (expression.includes('elementFromPoint')) {
          return Promise.resolve(true);
        }
        if (expression.includes('createTreeWalker')) {
          on.words();
          return Promise.resolve(5);
        }
        if (expression.includes('requestAnimationFrame')) {
          return Promise.resolve(true);
        }
        return evaluate(expression);
      },
    });
    const session = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
    });
    const visit = (change: Partial<NavigateRequest> = {}, entry?: Entry) =>
      session.navigate(
        {
          url: site('/a'),
          wait: { until: 'load' },
          capture,
          behavior: {
            seed,
            scroll_depth: 0.6,
            patience_ms: 15_000,
            dwell: 'fixed',
            wander: false,
            consent: options,
            ...(entry === undefined ? {} : { entry }),
          },
          ...change,
        },
        env,
      );
    /** Has the tab `one` hold the page whose link a visit clicks. */
    const holds = () =>
      session.navigate({ url: site('/from'), tab: 'one', wait: { until: 'load' }, capture }, env);
    /** The browser shows an empty tab in front, and tells of it. */
    const opens = () => {
      tabs.focused = false;
      report(true);
    };
    /** What there was of one kind after the first of another. */
    const after = (since: string, what: string) => {
      const from = done.findIndex((entry) => entry.what === since);
      return done.slice(from + 1).filter((entry) => entry.what === what);
    };
    const pressedAt = () => done.find((entry) => entry.what === 'press')?.at ?? Number.NaN;
    return { driver, tabs, done, file, note, on, session, holds, visit, opens, after, pressedAt };
  };
  const answered = { error: null, behavior: { consent: { outcome: 'answered' } } };

  it('looks at a tab the answer opened for the moment its seed gives, closes it as the persona is back, and turns the wheel then', async () => {
    const look = drawEmptyTabLook(
      tempo(PERSONA_SEED),
      new SeededRandom(PERSONA_SEED, `${EMPTY_TAB_LABEL}:${seed}`),
    );
    const { done, visit, opens, after, pressedAt } = rig(() => {
      opens();
    });
    expect(await visit()).toMatchObject(answered);
    const [front] = after('press', 'front');
    expect((front?.at ?? 0) - pressedAt()).toBeGreaterThanOrEqual(look - 5);
    expect((front?.at ?? 0) - pressedAt()).toBeLessThan(look + 150);
    expect(after('press', 'front')).toHaveLength(1);
    // Nothing between the press and the way back: no turn, and the tab stays.
    const press = done.findIndex((entry) => entry.what === 'press');
    expect(done.slice(press, press + 3).map((entry) => entry.what)).toEqual([
      'press',
      'front',
      'close',
    ]);
    expect(after('close', 'wheel down').length).toBeGreaterThan(0);
  }, 20_000);

  it('looks as long at one that is answered meanwhile, and closes it (F533)', async () => {
    const look = drawEmptyTabLook(
      tempo(PERSONA_SEED),
      new SeededRandom(PERSONA_SEED, `${EMPTY_TAB_LABEL}:${seed}`),
    );
    const { tabs, visit, opens, after, pressedAt } = rig(() => {
      opens();
      setTimeout(() => {
        tabs.open(site('/answered'));
      }, 100);
    });
    expect(await visit()).toMatchObject(answered);
    const away = (after('press', 'front')[0]?.at ?? 0) - pressedAt();
    expect(away).toBeGreaterThanOrEqual(look - 5);
    expect(away).toBeLessThan(look + 150);
    expect(after('press', 'front')).toHaveLength(1);
    expect(tabs.opened.map((entry) => entry.closed)).toEqual([true]);
  }, 20_000);

  it('turns no wheel from when a window begins to open until the persona is back from it (F282)', async () => {
    let came = 0;
    let coming = false;
    const { driver, tabs, done, visit, after } = rig(() => {
      came += 1;
      coming = true;
      // Shown a while after, and reported after that.
      setTimeout(() => {
        coming = false;
        tabs.focused = false;
      }, 300);
      setTimeout(() => {
        tabs.open(site('/window'));
      }, 500);
    });
    driver.comings = () => came;
    driver.coming = () => coming;
    expect(await visit()).toMatchObject(answered);
    const press = done.findIndex((entry) => entry.what === 'press');
    const kinds = done.slice(press + 1).map((entry) => entry.what);
    expect(kinds.slice(0, kinds.indexOf('front'))).not.toContain('wheel down');
    expect(kinds.slice(0, kinds.indexOf('close'))).toContain('front');
    expect(after('close', 'wheel down').length).toBeGreaterThan(0);
    expect(tabs.opened.map((entry) => entry.closed)).toEqual([true]);
  }, 20_000);

  it('waits for a window that is never shown no longer than the answer has', async () => {
    let came = 0;
    let within = Number.NaN;
    const { driver, session, visit, after } = rig(() => {
      came += 1;
      const own = session as unknown as {
        backToVisit(tabs: object, until: number): Promise<void>;
      };
      const back = own.backToVisit.bind(session);
      own.backToVisit = async (tabs) => {
        const began = Date.now();
        await back(tabs, began + 200);
        if (Number.isNaN(within)) {
          within = Date.now() - began;
        }
      };
    });
    driver.comings = () => came;
    driver.coming = () => came > 0;
    expect(await visit()).toMatchObject(answered);
    expect(within).toBeGreaterThanOrEqual(195);
    expect(within).toBeLessThan(1000);
    expect(after('press', 'wheel down').length).toBeGreaterThan(0);
  }, 20_000);

  it('gives the dialogs of every site the tab goes through one time, from the first it saw (F313)', async () => {
    // The first site's dialog goes away under the hand with its page, and
    // the site the tab came to is slow to show its own.
    const there = 'elsewhere.example.net';
    const slow = 300;
    let until = Number.NaN;
    let askedThere = Number.NaN;
    let pressed = false;
    const { driver, session, visit, opens } = rig(() => {
      pressed = true;
      opens();
    });
    const own = session as unknown as {
      backToVisit(tabs: object, until: number): Promise<void>;
    };
    const back = own.backToVisit.bind(session);
    own.backToVisit = (tabs, ends) => {
      until = Number.isNaN(until) ? ends : until;
      return back(tabs, ends);
    };
    const { page } = driver;
    const evaluate = page.evaluate.bind(page);
    const answers = new Map<string, () => Promise<unknown>>([
      [reads.control, () => Promise.resolve(null)],
      [consentLookExpression(null, hostname), () => Promise.resolve({ elsewhere: there })],
      [
        consentLookExpression(options, there),
        async () => {
          if (Number.isNaN(askedThere)) {
            askedThere = Date.now();
          }
          await sleep(slow);
          const controls = { reject: true, accept: true, settings: false };
          return { platform: 'one', index: 0, marker: false, ...controls };
        },
      ],
      [
        consentBoxExpression({ host: null, selectors: ['#no'] }, there),
        () => Promise.resolve({ x: 600, y: 600, width: 120, height: 40 }),
      ],
      [consentShownExpression(theDialog, there), () => Promise.resolve(!pressed)],
    ]);
    Object.assign(page, {
      evaluate: (expression: string) => answers.get(expression)?.() ?? evaluate(expression),
    });
    expect(await visit()).toMatchObject(answered);
    // The first dialog was seen before the second was looked for, and the
    // second only `slow` after that.
    expect(until - CONSENT_ANSWER_ALLOWANCE_MS).toBeLessThanOrEqual(askedThere);
  }, 20_000);

  it('goes on with the visit where the page does not come back, or the next tab opens each time', async () => {
    for (const again of [true, false]) {
      const { driver, note, visit, opens, after, pressedAt } = rig(() => {
        opens();
      });
      driver.front = async () => {
        await note('front');
        if (!again) {
          throw new Error('the tab was not put in front');
        }
        opens();
      };
      expect(await visit()).toMatchObject(answered);
      expect([again, after('press', 'front').length]).toEqual([again, again ? 3 : 1]);
      const turned = after('front', 'wheel down');
      expect(turned.length).toBeGreaterThan(0);
      // Three looks of two seconds at most.
      expect((turned[0]?.at ?? Infinity) - pressedAt()).toBeLessThan(8000);
    }
  }, 40_000);

  /** A visit whose hand only rests on the page. */
  const bare = { seed, scroll_depth: 0, dwell: 'fixed', wander: false } as const;
  const byLink: Entry = { from_url: site('/from'), max_backs: 0 };
  /** Has the element a visit waits for come with so many milliseconds left of its time. */
  const leaves = (driver: SessionDriver, ms: number) => {
    Object.assign(driver.page, {
      waitForSelector: (_: string, { timeout }: { timeout: number }) => sleep(timeout - ms),
    });
  };

  it('closes the browser’s file window that the click on a link opened, on the page it leads to (F443)', async () => {
    const { driver, tabs, done, file, note, holds, visit } = rig(() => {
      file.open = true;
      tabs.goes(site('/a'));
    });
    Object.assign(driver.page, { waitForSelector: () => note('element') });
    await holds();
    const result = await visit({ tab: 'one', wait: { until: 'load', selector: 'p' } }, byLink);
    expect(result).toMatchObject({ error: null, final_url: site('/a') });
    expect(result.behavior?.entry?.outcome).toBe('arrived');
    const kinds = done.map((entry) => entry.what);
    const next = kinds.slice(kinds.indexOf('press') + 1);
    // The wait for an element needs no hand, and keeps its time.
    expect(next.slice(0, 2)).toEqual(['element', 'Escape']);
    expect(kinds.filter((what) => what.startsWith('Escape'))).toEqual(['Escape']);
    expect(next).toContain('wheel down');
    const at = (what: string) => done.find((entry) => entry.what === what)?.at ?? Number.NaN;
    expect(at('Escape') - at('press')).toBeGreaterThan(300);
    expect(file.open).toBe(false);
  }, 40_000);

  it('answers a consent dialog and turns the wheel only once a file window over the page is closed (F443)', async () => {
    const { done, file, visit } = rig(() => {
      // The answer opens another.
      file.open = true;
    });
    file.open = true;
    expect(await visit()).toMatchObject(answered);
    const kinds = done.map((entry) => entry.what).filter((what) => what !== 'move');
    const wheel = kinds.indexOf('wheel down');
    expect(kinds.slice(0, wheel).filter((what) => what !== 'close')).toEqual([
      'Escape',
      'press',
      'Escape',
    ]);
    expect(file.open).toBe(false);
  }, 20_000);

  it('goes on with the visit where the file window stays, or its time ends, and presses nothing after it (F443)', async () => {
    const stays = rig(() => undefined);
    stays.file.open = true;
    stays.file.closes = false;
    expect(await stays.visit()).toMatchObject({ error: null, behavior: {} });
    const keys = (made: typeof stays) =>
      made.done.map((entry) => entry.what).filter((what) => what.startsWith('Escape'));
    expect(keys(stays)).toEqual(['Escape', 'Escape', 'Escape']);
    expect(stays.after('Escape', 'wheel down').length).toBeGreaterThan(0);
    // One the answer to the consent dialog opened is tried as often, and no more.
    const later = rig(() => {
      later.file.open = true;
    });
    later.file.closes = false;
    later.driver.comings = () => (later.file.open ? 1 : 0);
    expect(await later.visit()).toMatchObject(answered);
    expect(keys(later)).toEqual(['Escape', 'Escape', 'Escape']);
    expect(later.after('Escape', 'wheel down').length).toBeGreaterThan(0);
    // The look does not fit in what is left.
    const short = rig(() => {
      short.file.open = true;
      short.tabs.goes(site('/a'));
    });
    await short.holds();
    leaves(short.driver, 200);
    await short.visit({
      tab: 'one',
      timeout_ms: 6000,
      wait: { until: 'load', selector: 'p' },
      behavior: { ...bare, entry: byLink },
    });
    expect(short.done.map((entry) => entry.what)).toContain('press');
    expect(short.file.open).toBe(true);
    await sleep(3000);
    expect(keys(short)).toEqual([]);
  }, 60_000);

  it('closes the file window in a visit that only rests, one that opens meanwhile, and in the time a patience gives (F443)', async () => {
    const opened = () => {
      const made = rig(() => {
        made.file.open = true;
        made.tabs.goes(site('/a'));
      });
      return made;
    };
    // The wheel is not turned and nothing is clicked on the page.
    const rests = opened();
    await rests.holds();
    await rests.visit({ tab: 'one', dwell_ms: 5000, behavior: { ...bare, entry: byLink } });
    const at = (what: string) => rests.done.find((entry) => entry.what === what)?.at ?? Number.NaN;
    expect(at('Escape') - at('press')).toBeLessThan(5000);
    const meanwhile = rig(() => undefined);
    setTimeout(() => {
      meanwhile.file.open = true;
    }, 1500);
    await meanwhile.visit({ dwell_ms: 3000, behavior: bare });
    expect(meanwhile.done.map((entry) => entry.what)).toContain('Escape');
    expect([rests.file.open, meanwhile.file.open]).toEqual([false, false]);
    // The page came as the request's own time was all but over.
    const late = opened();
    await late.holds();
    leaves(late.driver, 200);
    await late.visit(
      { tab: 'one', timeout_ms: 6000, wait: { until: 'load', selector: 'p' } },
      byLink,
    );
    expect(late.file.open).toBe(false);
    expect(late.after('Escape', 'wheel down').length).toBeGreaterThan(0);
  }, 60_000);

  it('does nothing in a visit while a closing by hand goes on, and then presses one key at most (F390, F443)', async () => {
    for (const open of [false, true]) {
      const { done, file, note, on, session, visit } = rig(() => undefined);
      on.words = () => {
        on.words = () => undefined;
        file.open = open;
        // As a message's that goes on once the time of an answer is over.
        const { visitTabs } = session as unknown as {
          visitTabs: { closing: Promise<unknown> | null };
        };
        visitTabs.closing = sleep(3000).then(() => {
          visitTabs.closing = null;
          return note('closed');
        });
        void note('closing');
      };
      expect(await visit()).toMatchObject({ error: null });
      const kinds = done.map((entry) => entry.what);
      const [from, to] = [kinds.indexOf('closing'), kinds.indexOf('closed')];
      expect(from, String(open)).toBeGreaterThan(0);
      expect(kinds.slice(from + 1, to), String(open)).toEqual([]);
      const next = kinds.slice(to + 1).filter((what) => what !== 'move');
      expect(next.slice(0, 2), String(open)).toEqual(
        open ? ['Escape', 'wheel down'] : ['wheel down', 'wheel down'],
      );
      expect(kinds.filter((what) => what.startsWith('Escape'))).toHaveLength(open ? 1 : 0);
    }
  }, 40_000);

  /** Has Firefox's message of a file that broke off lie over the page, which goes with its key or stays. */
  const broken = (made: ReturnType<typeof rig>, stays: boolean, shown = true) => {
    const { driver, tabs, file, done } = made;
    const message = { shown, still: true, size: 1 };
    const covers = () => message.shown && !file.open;
    const front = driver.front.bind(driver);
    driver.front = async () => {
      await front();
      tabs.focused = !message.shown;
    };
    const { page } = driver;
    const evaluate = page.evaluate.bind(page);
    Object.assign(page, {
      evaluate: (expression: string) =>
        expression === 'document.hasFocus()' && (message.shown || file.open)
          ? Promise.resolve(false)
          : evaluate(expression),
    });
    driver.covered = () => Promise.resolve(covers());
    Object.assign(driver, {
      downloads: {
        get still() {
          return message.still;
        },
        get size() {
          return message.size;
        },
        begin: () => undefined,
        end: () => Promise.resolve(),
      },
    });
    const openInput = driver.openInput.bind(driver);
    driver.openInput = async () => {
      const device = await openInput();
      return {
        ...device,
        keyDown: async (key, covered) => {
          if (!covers()) {
            await device.keyDown(key, covered);
            return;
          }
          done.push({ what: `${key} to the message`, at: Date.now() });
          message.shown = stays;
        },
      };
    };
    return message;
  };

  it('goes on with the visit where the message of a file that broke off stays in front of its consent dialog (F476)', async () => {
    const made = rig(() => undefined);
    broken(made, true);
    expect(await made.visit()).toMatchObject(answered);
    const kinds = made.done.map((entry) => entry.what);
    const press = kinds.indexOf('press');
    // As often as in a flow, and no more once it stayed.
    expect(kinds.slice(0, press).filter((what) => what.startsWith('Escape')).length).toBe(2);
    expect(kinds.slice(press).filter((what) => what.startsWith('Escape'))).toEqual([]);
    expect(kinds.slice(press)).toContain('wheel down');
  }, 40_000);

  it('closes the message of a file that broke off in a visit as it closes a file window, with one key (F477)', async () => {
    const shallow = { ...bare, scroll_depth: 0.6, patience_ms: 15_000 };
    const escapes = (made: ReturnType<typeof rig>) =>
      made.done.map((entry) => entry.what).filter((what) => what.startsWith('Escape'));
    // There as the hand begins, no consent dialog looked for.
    const first = rig(() => undefined);
    broken(first, false);
    const began = Date.now();
    expect(await first.visit({ behavior: shallow })).toMatchObject({ error: null });
    const kinds = first.done
      .map((entry) => entry.what)
      .filter((what) => !['front', 'close', 'move'].includes(what));
    expect(kinds.slice(0, kinds.indexOf('wheel down'))).toEqual(['Escape to the message']);
    expect(escapes(first)).toHaveLength(1);
    // After a look at it, and six more once the page was put in front again.
    expect(first.done.find((entry) => entry.what.startsWith('Escape'))?.at).toBeGreaterThan(
      began + 1000,
    );
    // Between two turns of the wheel, and as the persona only rests.
    for (const behavior of [shallow, bare]) {
      const made = rig(() => undefined);
      const message = broken(made, false, false);
      const comes = () => {
        message.shown = true;
        made.done.push({ what: 'comes', at: Date.now() });
      };
      if (behavior === bare) {
        setTimeout(comes, 1000);
      } else {
        made.on.words = () => {
          made.on.words = () => undefined;
          comes();
        };
      }
      expect(await made.visit({ dwell_ms: 2000, behavior })).toMatchObject({ error: null });
      expect(escapes(made)).toEqual(['Escape to the message']);
      expect(message.shown).toBe(false);
      if (behavior === shallow) {
        const next = made.after('comes', 'wheel down')[0]?.at ?? Number.NaN;
        expect(next).toBeGreaterThan(made.after('comes', 'Escape to the message')[0]?.at ?? next);
      }
    }
    // The file window first, then the message.
    const both = rig(() => undefined);
    broken(both, false);
    both.file.open = true;
    await both.visit({ behavior: shallow });
    expect(escapes(both)).toEqual(['Escape', 'Escape to the message']);
  }, 90_000);

  it('presses no key in a visit where no file stands still or nothing lies over the page, and goes on where the message stays (F477)', async () => {
    const shallow = { ...bare, scroll_depth: 0.6, patience_ms: 20_000 };
    for (const how of ['stays', 'no still file', 'no file', 'no message', 'no time']) {
      const made = rig(() => undefined);
      const message = broken(made, true, how !== 'no message');
      message.still = how !== 'no still file';
      message.size = how === 'no file' ? 0 : 1;
      const began = Date.now();
      expect(
        await made.visit({
          behavior: how === 'no time' ? { ...shallow, patience_ms: 1000 } : shallow,
          ...(how === 'no time' ? { timeout_ms: 1500 } : {}),
        }),
        how,
      ).toMatchObject({ error: null });
      const keys = made.done.filter((entry) => entry.what.startsWith('Escape'));
      expect(keys.length, how).toBe(how === 'stays' ? 2 : 0);
      if (how !== 'no time') {
        expect(
          made.done.map((entry) => entry.what),
          how,
        ).toContain('wheel down');
      } else {
        // Nor is one pressed once the time is over.
        await sleep(2500);
        expect(made.done.map((entry) => entry.what)).not.toContain('Escape to the message');
        expect(Date.now() - began).toBeLessThan(8000);
      }
    }
  }, 120_000);

  it('closes a file window an entry with no page left open before the next click on that page (F443)', async () => {
    const { tabs, done, file, holds, visit } = rig(() => {
      file.open = true;
      tabs.reports('download', { url: () => site('/file.zip') });
    });
    await holds();
    // The click is answered with a file: no page comes, and nothing is waited for.
    expect((await visit({ tab: 'one' }, byLink)).error?.code).toBe('aborted');
    expect(done.map((entry) => entry.what)).not.toContain('Escape');
    expect(file.open).toBe(true);
    // The next click on that page finds it closed.
    done.length = 0;
    await visit({ tab: 'one' }, byLink);
    const kinds = done
      .map((entry) => entry.what)
      .filter((what) => !['move', 'close'].includes(what));
    expect(kinds.slice(0, 2)).toEqual(['Escape', 'press']);
  }, 40_000);

  it('closes what a page opens once the visit is over as it opens', async () => {
    const { done, visit, opens } = rig(() => undefined);
    expect(await visit()).toMatchObject(answered);
    done.length = 0;
    opens();
    await sleep(10);
    expect(done.map((entry) => entry.what)).toEqual(['close']);
  }, 20_000);

  it('waits for the document the answer leads to, and moves the mouse over it before the wheel turns', async () => {
    const { tabs, done, note, visit } = rig(() => {
      tabs.sendOn(site('/a?again'));
      setTimeout(() => {
        void note('came');
        tabs.goes(site('/a?again'));
      }, 600);
    });
    // As in Firefox, the page before is read until the next one is there.
    tabs.readsWait = false;
    expect(await visit()).toMatchObject({ ...answered, final_url: site('/a?again') });
    const kinds = done.map((entry) => entry.what);
    const came = kinds.indexOf('came');
    expect(kinds.slice(0, came)).not.toContain('wheel down');
    expect(kinds.slice(came + 1).find((what) => what !== 'close')).toBe('move');
    expect(kinds.slice(came)).toContain('wheel down');
  }, 20_000);

  it('goes on with its page, the mouse where it is, where the answer leads to a file', async () => {
    const file = site('/file.zip');
    for (const how of ['at once', 'later', 'after a redirect']) {
      const { tabs, done, visit } = rig(() => {
        const saved = () => {
          tabs.reports('download', { url: () => file });
        };
        if (how === 'after a redirect') {
          const hop = tabs.answer(site('/to-file'), 302, file);
          tabs.reports('request', hop.request());
          tabs.reports('response', hop);
          setTimeout(() => {
            const there = tabs.answer(file, 200, undefined, hop.request());
            tabs.reports('request', there.request());
            tabs.reports('response', there);
            saved();
          }, 400);
        } else {
          tabs.stalls(file);
          if (how === 'later') {
            setTimeout(saved, 400);
          } else {
            saved();
          }
        }
      });
      expect(await visit(), how).toMatchObject({ ...answered, final_url: site('/a') });
      const kinds = done.map((entry) => entry.what);
      const next = kinds.slice(kinds.indexOf('press') + 1);
      expect(next, how).toContain('wheel down');
      expect(next.slice(0, next.indexOf('wheel down')), how).not.toContain('move');
    }
  }, 30_000);

  it('does so where that document comes while the persona reads on', async () => {
    const { tabs, done, note, on, visit } = rig(() => undefined);
    let came = false;
    on.words = () => {
      if (!came) {
        came = true;
        void note('came');
        tabs.goes(site('/a?later'));
      }
    };
    expect(await visit()).toMatchObject({ ...answered, final_url: site('/a?later') });
    const kinds = done.map((entry) => entry.what);
    const next = kinds.slice(kinds.indexOf('came') + 1);
    expect(next).toContain('wheel down');
    expect(next.slice(0, next.indexOf('wheel down'))).toContain('move');
  }, 20_000);
});

describe('a flow whose page opened a tab no site has answered (F280)', () => {
  const env: OperationEnv = {
    artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-empty-tab-unused')),
    defaultArtifactPrefix: 'sidecar/test',
  };
  const capture = { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null };
  const seed = 'b'.repeat(64);
  const next = { action: 'click', selector: '#blank-next', human: false } as const;
  /** What the first looks of a flow with this seed come to. */
  const looksOf = (count: number) => {
    const random = new SeededRandom(PERSONA_SEED, `${EMPTY_TAB_LABEL}:${seed}`);
    return Array.from({ length: count }, () => drawEmptyTabLook(tempo(PERSONA_SEED), random));
  };
  /** Time for the first look and for one go back to the page, not for another (F533). */
  const oneGo = () => Math.ceil((looksOf(1)[0] ?? 0) + 1500);
  const rig = () => {
    const { driver, tabs } = scriptedDriver();
    const logged: unknown[][] = [];
    const at: { opened: number; fronts: number[] } = { opened: 0, fronts: [] };
    let report: (pending?: boolean) => void = () => undefined;
    const own = driver.onOpenedTab.bind(driver);
    driver.onOpenedTab = (listener) => {
      report = listener;
      own(listener);
    };
    const front = driver.front.bind(driver);
    driver.front = () => {
      at.fronts.push(Date.now() - at.opened);
      return front();
    };
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: { ...silentLog, warn: (...line: unknown[]) => void logged.push(line) },
    });
    /** The browser shows the empty tab in front, and tells of it. */
    const opens = () => {
      at.opened ||= Date.now();
      tabs.focused = false;
      report(true);
    };
    /** A flow whose first page opens such a tab, and what it does then. */
    const run = async (actions: FlowRequest['actions'], opened = opens) => {
      const events: FlowEvent[] = [];
      await on.flow(
        { actions: [{ action: 'goto', url: site('/a') }, ...actions], capture, behavior: { seed } },
        env,
        (event) => {
          if (events.push(event) === 1) {
            opened();
          }
        },
      );
      const steps = events.filter((event) => event.type === 'step').slice(1);
      return { steps, final: events.find((event) => event.type === 'final') };
    };
    return { driver, tabs, at, opens, run, logged };
  };

  it('says in the log what the display and the page told of the focus, where a step ends so (F668)', async () => {
    for (const keys of [true, false]) {
      const { driver, tabs, run, logged } = rig();
      tabs.frontable = false;
      // The display's word is another only once the tab is there.
      driver.keys = () => Promise.resolve(keys || tabs.focused);
      const { steps } = await run([{ ...next, timeout_ms: oneGo() }]);
      expect(steps[0]?.error).toContain('stays in front');
      expect(logged).toEqual([
        [
          expect.objectContaining({ keys, focused: false, refused: false }),
          "a flow's page is not taken for the one in front",
        ],
      ]);
    }
  }, 20_000);

  it('gets its page the focus back that a tab behind it took, by a moment at another window, and only as a step asks (F668)', async () => {
    // The site answers once the look at its tab is over, while a step rests that asks for no page in front.
    const answers = Math.ceil((looksOf(1)[0] ?? 0) + 500);
    const rests = answers + 2500;
    const taken = async (gives: boolean) => {
      const { driver, tabs, opens, run } = rig();
      const aways: { ms: number; after: number }[] = [];
      let lost = false;
      let from = 0;
      driver.robbed = () => Promise.resolve(lost);
      driver.leave = (ms) => {
        aways.push({ ms, after: Date.now() - from });
        lost = !gives;
        tabs.focused = gives;
        return Promise.resolve(gives);
      };
      const selector = 'a[href="https://www.example.org/b"]';
      const click = { action: 'click', selector, human: false } as const;
      const { steps } = await run([{ action: 'wait_for', ms: rests }, click], () => {
        from = Date.now();
        opens();
        setTimeout(() => {
          lost = true;
          tabs.frontable = false;
          tabs.open(site('/late'));
        }, answers);
      });
      return { aways, error: steps[1]?.error };
    };
    const back = await taken(true);
    expect(back.error).toBeNull();
    expect(back.aways).toHaveLength(1);
    const [away] = back.aways;
    expect(away?.ms).toBeGreaterThanOrEqual(500);
    expect(away?.ms).toBeLessThanOrEqual(1400);
    expect(away?.after).toBeGreaterThanOrEqual(rests - 50);
    // The same seed, the same moment.
    expect((await taken(true)).aways[0]?.ms).toBe(away?.ms);
    // Where it gives nothing the step fails as with any tab in front.
    expect((await taken(false)).error).toBe(
      `a tab the page opened (${site('/late')}) stays in front of the flow's page`,
    );
  }, 60_000);

  it('looks at it for the moment its seed gives, and goes back before the next step acts', async () => {
    const { tabs, at, opens, run } = rig();
    const { steps, final } = await run([next], () => {
      // Several that open together are one look.
      opens();
      opens();
    });
    const [look = 0] = looksOf(1);
    expect(steps).toMatchObject([{ ok: true }]);
    expect(at.fronts[0]).toBeGreaterThanOrEqual(look - 5);
    expect(at.fronts[0]).toBeLessThan(look + 150);
    expect(steps[0]?.duration_ms).toBeGreaterThanOrEqual(look - 20);
    // The tab its own click opened was answered.
    expect(tabs.opened.map((tab) => tab.url)).toEqual([site('/next')]);
    // The seed the moment was drawn from is reported, though no hand acted.
    expect(final).toMatchObject({ behavior: { seed, moves: 0, keys: 0 } });
  });

  it('reads on meanwhile, and fails the next step that acts where the page does not get the focus', async () => {
    const { tabs, run } = rig();
    tabs.frontable = false;
    const { steps } = await run([
      { action: 'wait_for', ms: 5 },
      { ...next, timeout_ms: oneGo() },
    ]);
    expect(steps.map((step) => [step.action, step.ok, step.error])).toEqual([
      ['wait_for', true, null],
      [
        'click',
        false,
        "a tab the page opened, whose site has not answered, stays in front of the flow's page",
      ],
    ]);
    expect(steps[0]?.duration_ms).toBeLessThan(300);
    expect(tabs.opened).toEqual([]);
  });

  it('puts the page in front again where the empty tab’s window took its focus once more, three times at most (F282)', async () => {
    for (const [gets, fronts, ok] of [
      [1, 1, true],
      [2, 2, true],
      [4, 4, true],
      [Infinity, 4, false],
    ] as const) {
      const { driver, tabs, run } = rig();
      const front = driver.front.bind(driver);
      let calls = 0;
      driver.front = () => {
        calls += 1;
        tabs.frontable = calls >= gets;
        return front();
      };
      const { steps } = await run([
        {
          action: 'click',
          selector: 'a[href="https://www.example.org/b"]',
          human: false,
          timeout_ms: oneGo(),
        },
      ]);
      expect([gets, calls, steps[0]?.ok, steps[0]?.error]).toEqual([
        gets,
        fronts,
        ok,
        ok
          ? null
          : "a tab the page opened, whose site has not answered, stays in front of the flow's page",
      ]);
    }
  }, 20_000);

  it('looks at the next one too that opened while a message of a broken file was closed (F390)', async () => {
    const { driver, tabs, opens, run } = rig();
    tabs.frontable = false;
    let message = true;
    let second = 0;
    driver.covered = () => Promise.resolve(message && !tabs.focused);
    Object.assign(driver, {
      downloads: { still: true, size: 1, begin: () => undefined, end: () => Promise.resolve() },
    });
    const device = await driver.openInput();
    driver.openInput = () =>
      Promise.resolve({
        ...device,
        keyDown: () => {
          message = false;
          tabs.frontable = true;
          tabs.focused = true;
          second = Date.now();
          opens();
          tabs.focused = true;
          return Promise.resolve();
        },
        keyUp: () => Promise.resolve(),
      });
    const { steps } = await run([next]);
    const acted = Date.now();
    expect(steps).toMatchObject([{ ok: true }]);
    expect(second).toBeGreaterThan(0);
    // The first look, the one at the message, and the hold's draw come before it.
    expect(acted - second).toBeGreaterThan(690);
  }, 20_000);

  it('goes back to its page again and again while the step has time, and acts then (F533)', async () => {
    for (const refuses of [false, true]) {
      const { driver, tabs, run } = rig();
      const front = driver.front.bind(driver);
      let calls = 0;
      driver.front = () => {
        calls += 1;
        // Firefox puts it in front and the page has no focus; Chrome does not say that it did.
        tabs.frontable = calls >= 7;
        return refuses && calls < 3 ? Promise.reject(new Error('no answer')) : front();
      };
      if (refuses) {
        tabs.frontable = true;
      }
      const { steps } = await run([{ ...next, timeout_ms: 20_000 }]);
      expect(steps.map((step) => step.error)).toEqual([null]);
      expect(calls).toBeGreaterThanOrEqual(refuses ? 3 : 7);
      expect(steps[0]?.duration_ms).toBeLessThan(15_000);
    }
  }, 40_000);

  it('fails a step whose time is over before the look is', async () => {
    const { tabs, run } = rig();
    const { steps } = await run([{ ...next, timeout_ms: 200 }]);
    expect(steps).toMatchObject([
      { ok: false, error: expect.stringContaining('after the 200 ms the step had') as string },
    ]);
    expect(tabs.opened).toEqual([]);
  });

  it('looks as long where the tab is answered meanwhile, or as it opens (F533)', async () => {
    const [look = 0] = looksOf(1);
    const onward = {
      action: 'click',
      selector: 'a[href="https://www.example.org/b"]',
      human: false,
    } as const;
    for (const pending of [true, false]) {
      const { tabs, at, opens, run } = rig();
      const { steps } = await run([onward], () => {
        if (pending) {
          opens();
          setTimeout(() => {
            tabs.open(site('/answered'));
          }, 100);
        } else {
          at.opened = Date.now();
          tabs.open(site('/answered'));
          // Another beside it is part of the look.
          tabs.open(site('/beside'));
        }
      });
      expect(steps).toMatchObject([{ ok: true, error: null }]);
      expect(at.fronts[0]).toBeGreaterThanOrEqual(look - 5);
      expect(at.fronts[0]).toBeLessThan(look + 150);
      expect(at.fronts).toHaveLength(1);
      expect(steps[0]?.duration_ms).toBeGreaterThanOrEqual(look - 20);
    }
  });

  it('sends nothing while the browser has not said that the page is back, and fails where it does not say so', async () => {
    const { driver, tabs, opens, run } = rig();
    let takes = 300;
    driver.front = () => sleep(takes);
    // As Chrome's pages: they say that they have the focus, whatever is in front.
    const opened = () => {
      opens();
      tabs.focused = true;
    };
    const follow = {
      action: 'click',
      selector: 'a[href="https://www.example.org/b"]',
      human: false,
    } as const;
    const [look = 0] = looksOf(1);
    const slow = await run([follow], opened);
    expect(slow.steps).toMatchObject([{ ok: true }]);
    expect(slow.steps[0]?.duration_ms).toBeGreaterThanOrEqual(look + 250);
    takes = 5000;
    const never = await run([{ ...follow, timeout_ms: oneGo() }], opened);
    expect(never.steps).toMatchObject([{ ok: false }]);
    expect(never.steps[0]?.error).toContain('stays in front');
  });

  it('draws the way from the mouse to the keys after a look from the looks’ stream, the hand’s own draws as without the tab', async () => {
    /**
     * A flow of two keys, the tab opened by the first or not: when each
     * went down, and every stream the flow drew from, by the first number
     * it gave, and how many it gave.
     */
    const draws = async (tabOpens: boolean) => {
      const { driver, opens, run } = rig();
      const quiet = () => Promise.resolve();
      const keys: number[] = [];
      let opened: number | null = null;
      driver.openInput = () =>
        Promise.resolve({
          screen: { width: 1920, height: 1080 },
          pointerPosition: () => Promise.resolve({ x: 960, y: 540 }),
          pointerMove: quiet,
          buttonDown: quiet,
          buttonUp: quiet,
          wheelNotch: quiet,
          levelsOf: () => ({
            shift: false,
            altGr: false,
            onLayout: true,
            keycode: null,
            compose: null,
          }),
          prepare: () => Promise.resolve({ characters: [] }),
          unprepare: quiet,
          keyDown: () => {
            keys.push(Date.now());
            return Promise.resolve();
          },
          keyUp: () => {
            // The first key's page opens the tab as the key goes up.
            if (tabOpens && opened === null) {
              opened = Date.now();
              opens();
            }
            return Promise.resolve();
          },
          flush: quiet,
          close: quiet,
        });
      const streams = new Map<SeededRandom, { first: bigint; given: number }>();
      const own = (
        Object.getOwnPropertyDescriptor(SeededRandom.prototype, 'nextUint64') as {
          value: (this: SeededRandom) => bigint;
        }
      ).value;
      const spy = vi.spyOn(SeededRandom.prototype, 'nextUint64').mockImplementation(function (
        this: SeededRandom,
      ) {
        const value = own.call(this);
        const seen = streams.get(this);
        streams.set(this, { first: seen?.first ?? value, given: (seen?.given ?? 0) + 1 });
        return value;
      });
      try {
        const { steps } = await run(
          [
            { action: 'press', key: 'a' },
            { action: 'press', key: 'b' },
          ],
          () => undefined,
        );
        return {
          steps,
          keys: keys.map((at) => at - (opened ?? 0)),
          streams: [...streams.values()],
        };
      } finally {
        spy.mockRestore();
      }
    };
    const looks = new SeededRandom(PERSONA_SEED, `${EMPTY_TAB_LABEL}:${seed}`);
    const lookFirst = new SeededRandom(PERSONA_SEED, `${EMPTY_TAB_LABEL}:${seed}`).nextUint64();
    // What the looks' stream gives for the look and for the way back to the keys.
    const look = drawEmptyTabLook(tempo(PERSONA_SEED), looks);
    const travel = drawHandTravel(motorProfile(PERSONA_SEED), looks);
    const given = (() => {
      const replay = new SeededRandom(PERSONA_SEED, `${EMPTY_TAB_LABEL}:${seed}`);
      let count = 0;
      const own = replay.nextUint64.bind(replay);
      replay.nextUint64 = () => {
        count += 1;
        return own();
      };
      drawEmptyTabLook(tempo(PERSONA_SEED), replay);
      drawHandTravel(motorProfile(PERSONA_SEED), replay);
      return count;
    })();
    const still = await draws(false);
    const away = await draws(true);
    expect(still.steps).toMatchObject([{ ok: true }, { ok: true }]);
    expect(away.steps).toMatchObject([{ ok: true }, { ok: true }]);
    // The looks' stream gave the look and the way back, and nothing else.
    expect(away.streams.filter((stream) => stream.first === lookFirst)).toEqual([
      { first: lookFirst, given },
    ]);
    // Every other stream gave what it gave without the tab.
    const order = (list: { first: bigint; given: number }[]) =>
      list
        .filter((stream) => stream.first !== lookFirst)
        .map((stream) => `${String(stream.first)}:${String(stream.given)}`)
        .sort();
    expect(order(away.streams)).toEqual(order(still.streams));
    // The next key waits for the way back from the mouse once the page is back.
    expect(away.keys[1]).toBeGreaterThanOrEqual(look + travel - 20);
  }, 30_000);

  it('leaves the tab of what comes next where it is when a look outlasts its flow', async () => {
    const { at, run } = rig();
    const { steps } = await run([{ action: 'wait_for', ms: 5 }]);
    expect(steps).toMatchObject([{ ok: true }]);
    const [look = 0] = looksOf(1);
    await sleep(look + 300);
    expect(at.fronts).toEqual([]);
  });

  it('gives up on a page that opens the next one each time it has the focus again', async () => {
    const { driver, tabs, at, opens, run } = rig();
    const front = driver.front.bind(driver);
    driver.front = async () => {
      await front();
      setTimeout(opens, 10);
    };
    const { steps } = await run([next]);
    expect(steps).toMatchObject([
      {
        ok: false,
        error:
          'the page opened a tab in front of itself again each of the 3 times the persona came back to it',
      },
    ]);
    expect(at.fronts).toHaveLength(3);
    expect(tabs.opened).toEqual([]);
  }, 20_000);
});

/** What a step waits by in a page (behavior/waits.ts), and nothing else; `open` counts what still waits. */
const waitsOf = (
  later: (run: () => void, ms: number) => void,
  nextFrame: () => number,
  open = new Set<unknown>(),
) => ({
  document: { documentElement: {} },
  AbortSignal: {
    timeout: (ms: number) => ({
      addEventListener: (_type: 'abort', run: () => void) => {
        open.add(run);
        later(() => {
          if (open.delete(run)) {
            run();
          }
        }, ms);
      },
      removeEventListener: (_type: 'abort', run: () => void) => {
        open.delete(run);
      },
    }),
  },
  IntersectionObserver: class {
    constructor(private readonly seen: () => void) {}
    observe() {
      open.add(this);
      later(() => {
        if (open.has(this)) {
          this.seen();
        }
      }, nextFrame());
    }
    disconnect() {
      open.delete(this);
    }
  },
});

describe('the waits of a step in the page', () => {
  /** How a read ends on a page that has loaded nothing, painted nothing, and draws at `frames`. */
  const ended = async (expression: string, frames: number) => {
    const timers: { at: number; run: () => void }[] = [];
    const open = new Set<unknown>();
    let now = 0;
    let said: { answer: unknown; at: number; open: number } | undefined;
    const later = (run: () => void, ms: number) => {
      timers.push({ at: now + ms, run });
    };
    const read = runInNewContext(expression, {
      performance: { now: () => now, getEntriesByType: () => [] },
      ...waitsOf(later, () => frames, open),
    }) as Promise<unknown>;
    void read.then((answer) => {
      said = { answer, at: now, open: open.size };
    });
    for (;;) {
      await new Promise((resolve) => setImmediate(resolve));
      timers.sort((one, other) => one.at - other.at);
      const next = timers.shift();
      if (said !== undefined || next === undefined || next.at === Infinity) {
        return said;
      }
      now = next.at;
      next.run();
    }
  };

  it('are no timers and no frames asked for, and none is open once the answer is there', async () => {
    for (const read of [readPainted(1000), readShows(1000), READ_FIRST_PAINT]) {
      expect(read).not.toMatch(/setTimeout|setInterval|requestAnimationFrame|requestIdleCallback/);
    }
    expect(await ended(readPainted(1000), 16)).toEqual({ answer: true, at: 32, open: 0 });
    expect(await ended(readShows(1000), 16)).toEqual({ answer: true, at: 16, open: 0 });
    // Rendered from 16 ms on: held for 650 ms, looked at every 25, and a frame.
    expect(await ended(READ_FIRST_PAINT, 16)).toEqual({ answer: false, at: 691, open: 0 });
  });

  it('end at their limit where no frame comes', async () => {
    expect(await ended(readPainted(1000), Infinity)).toEqual({ answer: false, at: 1000, open: 0 });
    expect(await ended(readShows(1000), Infinity)).toEqual({ answer: false, at: 1000, open: 0 });
    expect(await ended(READ_FIRST_PAINT, Infinity)).toEqual({ answer: null, at: 2000, open: 0 });
  });
});

describe('a page the browser holds back until it paints (F421)', () => {
  /** When the read ends, and what it says, on a page whose times are these. */
  const reading = async (page: {
    asked?: number;
    paints?: number;
    loads?: number;
    frames?: number;
  }) => {
    const { asked = 0, paints = Infinity, loads = Infinity, frames = Infinity } = page;
    let now = asked;
    const timers: { at: number; run: () => void }[] = [];
    const later = (run: () => void, ms: number) => timers.push({ at: now + ms, run });
    const said: { painted: boolean | null; at: number }[] = [];
    const read = runInNewContext(READ_FIRST_PAINT, {
      performance: {
        now: () => now,
        getEntriesByType: (type: string) => {
          if (type === 'paint') {
            return now >= paints ? [{}] : [];
          }
          return [{ loadEventStart: now >= loads ? loads : 0 }];
        },
      },
      ...waitsOf(later, () => Math.max(16, frames - now)),
    }) as Promise<boolean | null>;
    void read.then((painted) => said.push({ painted, at: now }));
    const settle = () => new Promise((resolve) => setImmediate(resolve));
    await settle();
    while (said.length === 0) {
      timers.sort((one, other) => one.at - other.at);
      const next = timers.shift();
      if (next === undefined || next.at === Infinity) {
        break;
      }
      now = next.at;
      next.run();
      await settle();
    }
    return said[0];
  };

  it('is waited for until it paints, or the hold is over, and never longer than two seconds', async () => {
    expect(await reading({ paints: 0, loads: 0, frames: 0 })).toEqual({ painted: true, at: 0 });
    expect(await reading({ paints: 200, loads: 0, frames: 0 })).toEqual({ painted: true, at: 200 });
    // It counts from the `load` event, whenever the page is asked.
    const loaded = await reading({ asked: 400, loads: 300, frames: 0 });
    expect(loaded?.painted).toBe(false);
    expect(loaded?.at).toBeGreaterThanOrEqual(950);
    expect(loaded?.at).toBeLessThan(1000);
    expect(await reading({ asked: 5000, loads: 300, frames: 0 })).toEqual({
      painted: false,
      at: 5016,
    });
    // It still loads: the hold counts from its first frame.
    const loading = await reading({ frames: 900 });
    expect(loading?.painted).toBe(false);
    expect(loading?.at).toBeGreaterThanOrEqual(1550);
    expect(loading?.at).toBeLessThan(1600);
    // Its stylesheet never comes: no frame, no `load`, no paint.
    expect(await reading({})).toEqual({ painted: null, at: 2000 });
  });

  const session = (holds: boolean, says: () => Promise<unknown>, readLimitMs = 10_000) => {
    const { driver, tabs } = scriptedDriver();
    const did: string[] = [];
    const page = driver.page;
    const evaluate = page.evaluate.bind(page);
    Object.assign(driver, { holdsFirstPaint: holds });
    Object.assign(page, {
      evaluate: (expression: string) => {
        if (expression !== READ_FIRST_PAINT) {
          return evaluate(expression);
        }
        did.push('asked');
        return says();
      },
      click: (_selector: string, { timeout }: { timeout: number }) => {
        did.push('clicked');
        given.push(timeout);
        return Promise.resolve();
      },
      hover: () => {
        did.push('hovered');
        return Promise.resolve();
      },
      keyboard: {
        press: () => {
          did.push('pressed');
          return Promise.resolve();
        },
      },
    });
    const given: number[] = [];
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs,
    });
    const run = async (actions: FlowRequest['actions']) => {
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions,
          capture: {
            dom: false,
            raw: false,
            xhr: null,
            console: false,
            screenshot: null,
            pdf: null,
          },
        },
        {
          artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-first-paint-unused')),
          defaultArtifactPrefix: 'sidecar/test',
        },
        (event) => events.push(event),
      );
      return events.filter((event) => event.type === 'step').map((step) => step.error);
    };
    return { run, did, given, tabs };
  };
  const press = { action: 'press', key: 'Tab', human: false } as const;
  const click = { action: 'click', selector: '#a', human: false } as const;
  const hover = { action: 'hover', selector: '#a', human: false } as const;
  const open = (to: string) => ({ action: 'goto', url: site(to) }) as const;

  it('gets the driver’s click, hover and key once it is given them, and is waited for once', async () => {
    const painted = session(true, () => Promise.resolve(true));
    expect(await painted.run([open('/a'), hover, click, press])).toEqual([null, null, null, null]);
    expect(painted.did).toEqual(['asked', 'hovered', 'asked', 'clicked', 'asked', 'pressed']);
    // A page that paints nothing is waited for once, the next one again.
    const bare = session(true, () => sleep(60).then(() => false));
    await bare.run([open('/a'), { ...click, timeout_ms: 1000 }, press, press, open('/b'), press]);
    expect(bare.did).toEqual(['asked', 'clicked', 'pressed', 'pressed', 'asked', 'pressed']);
    // One that had not begun to show by then is waited for again.
    const late = session(true, () => Promise.resolve(null));
    await late.run([open('/a'), press, press]);
    expect(late.did).toEqual(['asked', 'pressed', 'asked', 'pressed']);
    // The wait is part of the step's time.
    expect(bare.given[0]).toBeLessThanOrEqual(1000 - 55);
    // A browser that holds nothing back is asked nothing.
    const free = session(false, () => Promise.resolve(false));
    await free.run([open('/a'), click, press]);
    expect(free.did).toEqual(['clicked', 'pressed']);
  });

  it('is asked nothing while the tab waits for its next document', async () => {
    // That document never comes: the flow's own reads give up on it soon.
    const { run, did, tabs } = session(true, () => Promise.resolve(true), 300);
    const steps = run([open('/a'), { action: 'wait_for', ms: 100 }, press]);
    await sleep(50);
    tabs.sendOn(site('/slow'));
    await vi.waitFor(() => {
      expect(did).toEqual(['pressed']);
    });
    await steps;
  });

  it('holds no key back for a page that does not answer, nor for one that went away', async () => {
    const stuck = session(true, () => new Promise(() => undefined));
    const began = Date.now();
    expect(await stuck.run([open('/a'), press])).toEqual([null, null]);
    expect(stuck.did).toEqual(['asked', 'pressed']);
    expect(Date.now() - began).toBeLessThan(5000);
    const gone = session(true, () => Promise.reject(new Error('Execution context was destroyed')));
    expect(await gone.run([open('/a'), press])).toEqual([null, null]);
    expect(gone.did).toEqual(['asked', 'pressed']);
  }, 20_000);
});

describe('a page that shows nothing yet (F555)', () => {
  /** What the read says, and when, on a page whose times are these. */
  const reading = async (page: { paints?: number; loads?: number; frames?: number }) => {
    const { paints = Infinity, loads = Infinity, frames = Infinity } = page;
    let now = 0;
    const timers: { at: number; run: () => void }[] = [];
    const later = (run: () => void, ms: number) => timers.push({ at: now + ms, run });
    let said: { shows: boolean; at: number } | undefined;
    const read = runInNewContext(readShows(1000), {
      performance: {
        getEntriesByType: (type: string) =>
          type === 'paint'
            ? now >= paints
              ? [{}]
              : []
            : [{ loadEventStart: now >= loads ? loads : 0 }],
      },
      ...waitsOf(later, () => frames),
    }) as Promise<boolean>;
    void read.then((shows) => {
      said ??= { shows, at: now };
    });
    for (;;) {
      await new Promise((resolve) => setImmediate(resolve));
      timers.sort((one, other) => one.at - other.at);
      const next = timers.shift();
      if (said !== undefined || next === undefined) {
        return said;
      }
      now = next.at;
      next.run();
    }
  };

  it('shows once it painted, loaded or draws, and not before', async () => {
    expect(await reading({ paints: 0 })).toEqual({ shows: true, at: 0 });
    expect(await reading({ paints: 300 })).toEqual({ shows: true, at: 300 });
    // An empty page paints nothing, ever.
    expect(await reading({ loads: 500 })).toEqual({ shows: true, at: 500 });
    expect(await reading({ frames: 16 })).toEqual({ shows: true, at: 16 });
    expect(await reading({})).toEqual({ shows: false, at: 1000 });
  });

  it('is given no key before it does, and fails the step where it never does', async () => {
    let shows: () => Promise<unknown> = () => Promise.resolve(true);
    const did: string[] = [];
    const press = async (more: object = {}) => {
      did.length = 0;
      const { driver } = scriptedDriver();
      const { page } = driver;
      const evaluate = page.evaluate.bind(page);
      Object.assign(page, {
        evaluate: (expression: string) => {
          if (!/^new Promise[\s\S]*const loaded = [\s\S]*'paint'/.test(expression)) {
            return evaluate(expression);
          }
          did.push('asked');
          return shows();
        },
        keyboard: {
          press: () => {
            did.push('pressed');
            return Promise.resolve();
          },
        },
      });
      const on = new PageSession({
        driver,
        personaSeed: PERSONA_SEED,
        selftestPages: [],
        log: silentLog,
        readLimitMs: 10_000,
      });
      const events: FlowEvent[] = [];
      await on.flow(
        {
          actions: [
            { action: 'goto', url: site('/a') },
            { action: 'press', key: 'j', human: false, ...more },
          ],
          capture: {
            dom: false,
            raw: false,
            xhr: null,
            console: false,
            screenshot: null,
            pdf: null,
          },
        },
        {
          artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-shows-unused')),
          defaultArtifactPrefix: 'sidecar/test',
        },
        (event) => events.push(event),
      );
      return events.filter((event) => event.type === 'step').at(-1)?.error;
    };
    expect([await press(), did]).toEqual([null, ['asked', 'pressed']]);
    const blank = () => sleep(100).then(() => false);
    shows = () => (did.length < 4 ? blank() : Promise.resolve(true));
    expect([await press(), did]).toEqual([null, ['asked', 'asked', 'asked', 'asked', 'pressed']]);
    // Its stylesheet never comes.
    shows = blank;
    expect(await press({ timeout_ms: 400 })).toMatch(
      /^the page showed nothing within \d+ ms, so j was not pressed$/,
    );
    expect(did).not.toContain('pressed');
    // One that answers nothing, and one that cannot be asked, get the key as before.
    shows = () => new Promise(() => undefined);
    expect([await press(), did]).toEqual([null, ['asked', 'pressed']]);
    shows = () => Promise.reject(new Error('no such world'));
    expect([await press(), did]).toEqual([null, ['asked', 'pressed']]);
  }, 20_000);
});

describe('a flow that asks before it acts, in Chrome (F388, F421)', () => {
  it('has waited for the first paint before it asks', async () => {
    const { driver } = scriptedDriver();
    const did: string[] = [];
    const page = driver.page;
    const evaluate = page.evaluate.bind(page);
    Object.assign(driver, { holdsFirstPaint: true });
    Object.assign(page, {
      evaluate: (expression: string) => {
        if (!expression.includes("getEntriesByType('paint')")) {
          return evaluate(expression);
        }
        did.push('painted');
        return Promise.resolve(true);
      },
      keyboard: {
        press: () => {
          did.push('pressed');
          return Promise.resolve();
        },
      },
    });
    const on = new PageSession({
      driver,
      personaSeed: PERSONA_SEED,
      selftestPages: [],
      log: silentLog,
      readLimitMs: 10_000,
    });
    await on.flow(
      {
        actions: [
          { action: 'goto', url: site('/a') },
          { action: 'press', key: 'Tab', human: false },
        ],
        capture: {
          dom: false,
          raw: false,
          xhr: null,
          console: false,
          screenshot: null,
          pdf: null,
        },
      },
      {
        artifacts: new ArtifactWriter(path.join(tmpdir(), 'kage-asks-to-act-unused')),
        defaultArtifactPrefix: 'sidecar/test',
        askToAct: () => {
          did.push('asked');
          return Promise.resolve();
        },
      },
      () => undefined,
    );
    // Looked at for something to see (F555), and for its first paint.
    expect(did.slice(0, 3)).toEqual(['painted', 'painted', 'asked']);
    expect(did.at(-1)).toBe('pressed');
  });
});
