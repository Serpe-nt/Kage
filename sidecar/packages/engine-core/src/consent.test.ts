import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { Script, runInNewContext } from 'node:vm';

import {
  CONSENT_ANSWER_ALLOWANCE_MS,
  type ConsentAnswer,
  type ConsentOptions,
  type ConsentText,
} from '@kage/contract';
import { describe, expect, it } from 'vitest';

import { InputCovered, type Clock } from './behavior/device.js';
import { BehaviorError } from './behavior/human.js';
import {
  CONSENT_PREFIX,
  ConsentHand,
  consentAskOf,
  consentAtExpression,
  consentBoxExpression,
  consentChoicesOffExpression,
  consentFindOf,
  consentLookExpression,
  consentSelector,
  consentShownExpression,
  controlOf,
  dialogOf,
  panelOf,
  settingsOf,
  type ConsentAsk,
  type ConsentElsewhere,
  type ConsentFind,
  type ConsentHandParts,
  type ConsentLook,
  type ConsentPage,
} from './consent.js';
import { silentLog, type EngineLog } from './engine.js';
import { SeededRandom } from './seeded-random.js';

/** Options that ask for an answer everywhere: what they ask at any site too. */
type Asking = ConsentOptions & { readonly answer: ConsentAnswer };

/** The host the requests of these tests ask for. */
const HOST = 'www.example.org';

const OPTIONS: Asking = {
  answer: 'reject',
  sites: [],
  platforms: [
    {
      id: 'onetrust',
      marker: ['#onetrust-consent-sdk'],
      shadow_host: null,
      dialog: ['#onetrust-banner-sdk'],
      reject: ['#onetrust-reject-all-handler'],
      accept: ['#onetrust-accept-btn-handler'],
      settings: ['#onetrust-pc-btn-handler'],
      panel: ['#onetrust-pc-sdk'],
      panel_reject: ['.ot-pc-refuse-all-handler'],
      panel_save: ['.save-preference-btn-handler'],
      choices: ['#onetrust-pc-sdk input.category-switch-handler'],
    },
    {
      id: 'usercentrics',
      marker: ['#usercentrics-root'],
      shadow_host: '#usercentrics-root',
      dialog: ['[data-testid="uc-default-banner"]'],
      reject: ['[data-testid="uc-deny-all-button"]'],
      accept: ['[data-testid="uc-accept-all-button"]'],
      settings: [],
      panel: [],
      panel_reject: [],
      panel_save: [],
      choices: [],
    },
  ],
  text: {
    container: ['cookie'],
    reject: ['reject all'],
    accept: ['accept all'],
    settings: [],
    panel_reject: [],
    save: [],
  },
  look_ms: 3000,
};

const NOTHING: ConsentLook = {
  platform: null,
  index: -1,
  marker: false,
  reject: false,
  accept: false,
  settings: false,
};
const ONETRUST: ConsentLook = {
  platform: 'onetrust',
  index: 0,
  marker: true,
  reject: true,
  accept: true,
  settings: true,
};

/** A clock that moves only when slept on. */
function fakeClock(): Clock & { slept: number[] } {
  let now = 0;
  const slept: number[] = [];
  return {
    slept,
    now: () => now,
    sleep: (ms: number) => {
      slept.push(ms);
      now += Math.max(0, ms);
      return Promise.resolve();
    },
  };
}

/** A page that shows what its script says, look by look. */
function fakePage(
  looks: (ConsentLook | null)[],
  options: {
    on?: boolean[];
    shows?: boolean[];
    off?: boolean[];
    showing?: (find: ConsentFind) => boolean | null;
  } = {},
) {
  const on = [...(options.on ?? [true])];
  const shows = [...(options.shows ?? [false])];
  const off = [...(options.off ?? [true])];
  const asked: {
    onControl: ConsentFind[];
    shows: ConsentFind[];
    off: ConsentFind[];
    looks: number;
  } = {
    onControl: [],
    shows: [],
    off: [],
    looks: 0,
  };
  const page: ConsentPage = {
    host: HOST,
    look: () => {
      asked.looks += 1;
      const next = looks.length > 1 ? looks.shift() : looks[0];
      return Promise.resolve(next === undefined ? NOTHING : next);
    },
    onControl: (find) => {
      asked.onControl.push(find);
      return Promise.resolve(on.length > 1 ? (on.shift() ?? false) : (on[0] ?? false));
    },
    shows: (find) => {
      asked.shows.push(find);
      if (options.showing !== undefined) {
        return Promise.resolve(options.showing(find));
      }
      return Promise.resolve(shows.length > 1 ? (shows.shift() ?? false) : (shows[0] ?? false));
    },
    choicesOff: (find) => {
      asked.off.push(find);
      return Promise.resolve(off.length > 1 ? (off.shift() ?? false) : (off[0] ?? false));
    },
  };
  return { page, asked };
}

/** A hand that records what it was asked to do, and with which stream. */
function fakeHand(options: { hover?: Error; thinking?: number; covered?: number } = {}) {
  const done: string[] = [];
  let stream: SeededRandom | null = null;
  const hand: ConsentHandParts = {
    aside: async (random, work) => {
      stream = random;
      try {
        return await work();
      } finally {
        stream = null;
      }
    },
    hover: (selector: string) => {
      done.push(`hover ${selector}`);
      if (stream === null) {
        throw new Error('the hand moved outside its own stream');
      }
      return options.hover === undefined ? Promise.resolve() : Promise.reject(options.hover);
    },
    pressButton: () => {
      if (done.filter((step) => step === 'covered').length < (options.covered ?? 0)) {
        done.push('covered');
        return Promise.reject(new InputCovered('something is in front'));
      }
      done.push('press');
      return Promise.resolve(true);
    },
    drawThinking: () => options.thinking ?? 700,
  };
  return { hand, done };
}

const recording = (): EngineLog & { lines: string[] } => {
  const lines: string[] = [];
  return {
    lines,
    info: (_fields, message) => lines.push(`info ${message}`),
    warn: (_fields, message) => lines.push(`warn ${message}`),
    error: (_fields, message) => lines.push(`error ${message}`),
  };
};

const stream = () => new SeededRandom('c'.repeat(64), 'consent:request');

describe('the answer to a consent dialog (F89)', () => {
  it('answers a dialog it sees before the first scroll by hand, on the control asked for', async () => {
    const { page, asked } = fakePage([ONETRUST]);
    const { hand, done } = fakeHand();
    const clock = fakeClock();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
    expect(consent.report).toEqual({
      outcome: 'not_seen',
      platform: null,
      asked: 'reject',
      answered: null,
      layer: null,
    });
    expect(await consent.first()).toBe(true);
    const control = { host: null, selectors: ['#onetrust-reject-all-handler'] };
    expect(done).toEqual([`hover ${consentSelector(control, HOST)}`, 'press']);
    expect(asked.onControl).toEqual([control]);
    // The persona read the dialog first; then it looked whether it went away.
    expect(clock.slept[0]).toBe(700);
    expect(asked.shows).toEqual([{ host: null, selectors: ['#onetrust-banner-sdk'], area: true }]);
    expect(consent.report).toEqual({
      outcome: 'answered',
      platform: 'onetrust',
      asked: 'reject',
      answered: 'reject',
      layer: 1,
    });
    // Once seen, nothing is looked for again.
    const looks = asked.looks;
    expect(await consent.between()).toBe(false);
    expect(await consent.first()).toBe(false);
    expect(asked.looks).toBe(looks);
  });

  it('accepts where the policy says so, inside a shadow root', async () => {
    const look: ConsentLook = {
      platform: 'usercentrics',
      index: 1,
      marker: true,
      reject: true,
      accept: true,
      settings: false,
    };
    const { page, asked } = fakePage([look]);
    const { hand } = fakeHand();
    const consent = new ConsentHand(
      { ...OPTIONS, answer: 'accept' },
      page,
      hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await consent.first();
    expect(asked.onControl).toEqual([
      { host: '#usercentrics-root', selectors: ['[data-testid="uc-accept-all-button"]'] },
    ]);
    expect(consent.report).toMatchObject({
      outcome: 'answered',
      platform: 'usercentrics',
      answered: 'accept',
    });
  });

  describe('on another site than the one asked for (F313)', () => {
    const options: ConsentOptions = {
      ...OPTIONS,
      sites: [
        { domain: 'example.net', answer: 'accept' },
        { domain: 'quiet.example.net', answer: 'leave' },
        { domain: 'loud.quiet.example.net', answer: 'reject' },
        { domain: '[2001:db8::1]', answer: 'leave' },
      ],
    };

    /** A tab that shows the documents of these hosts, one look each, and a dialog on every one. */
    const tab = (hosts: readonly string[], shown: ConsentLook = ONETRUST) => {
      const { page, asked } = fakePage([]);
      const looks: { host: string; answer: ConsentAnswer | null }[] = [];
      const controls: string[] = [];
      const left = [...hosts];
      page.look = (ask: ConsentAsk | null, host: string) => {
        const at = (left.length > 1 ? left.shift() : left[0]) ?? HOST;
        const looked: ConsentLook | ConsentElsewhere =
          at === host ? (ask === null ? NOTHING : shown) : { elsewhere: at };
        looks.push({ host, answer: ask?.answer ?? null });
        return Promise.resolve(looked);
      };
      page.onControl = (find, host) => {
        asked.onControl.push(find);
        controls.push(host);
        return Promise.resolve(true);
      };
      return { page, asked, looks, controls };
    };
    const hand = (page: ConsentPage, asks: ConsentOptions = options) =>
      new ConsentHand(asks, page, fakeHand().hand, stream(), silentLog, fakeClock());

    it('asks what the nearest name says, and the rest what holds elsewhere', () => {
      for (const [host, answer] of [
        [HOST, 'reject'],
        ['example.net', 'accept'],
        ['example.net.', 'accept'],
        ['www.example.net', 'accept'],
        ['notexample.net', 'reject'],
        ['quiet.example.net', null],
        ['a.quiet.example.net', null],
        ['loud.quiet.example.net', 'reject'],
        ['[2001:db8::1]', null],
        ['', 'reject'],
      ] as const) {
        expect(consentAskOf(options, host)?.answer ?? null, host).toBe(answer);
      }
      const nowhere: ConsentOptions = { ...options, answer: 'leave' };
      expect(consentAskOf(nowhere, HOST)).toBeNull();
      expect(consentAskOf(nowhere, 'example.net')?.answer).toBe('accept');
    });

    it('answers as the site the tab came to says', async () => {
      const { page, asked, looks, controls } = tab(['www.example.net']);
      const consent = hand(page);
      expect(await consent.first()).toBe(true);
      expect(asked.onControl).toEqual([
        { host: null, selectors: ['#onetrust-accept-btn-handler'] },
      ]);
      expect(controls).toEqual(['www.example.net']);
      expect(consent.report).toMatchObject({ outcome: 'answered', asked: 'accept' });
      expect(looks).toEqual([
        { host: HOST, answer: 'reject' },
        { host: 'www.example.net', answer: 'accept' },
      ]);
    });

    it('leaves the dialog of a site whose dialogs are left, and reports none', async () => {
      const { page, asked } = tab(['quiet.example.net']);
      const consent = hand(page);
      expect(await consent.first()).toBe(false);
      expect(await consent.between()).toBe(false);
      expect(asked.onControl).toEqual([]);
      expect(consent.report).toBeNull();
    });

    it('answers a site that is named where nothing else is, and the site it is sent on to later', async () => {
      const nowhere: ConsentOptions = { ...options, answer: 'leave' };
      const { page } = tab([HOST, 'example.net']);
      const consent = hand(page, nowhere);
      expect(consent.report).toBeNull();
      expect(await consent.first()).toBe(false);
      expect(consent.report).toBeNull();
      expect(await consent.between()).toBe(true);
      expect(consent.report).toMatchObject({ outcome: 'answered', asked: 'accept' });
    });

    it('keeps what it saw of a dialog when the tab goes on to a site that shows none', async () => {
      const shut: ConsentLook = { ...ONETRUST, reject: false, settings: false };
      const { page } = tab([HOST, 'quiet.example.net'], shut);
      const consent = hand(page);
      await consent.first();
      await consent.between();
      expect(consent.report).toMatchObject({ outcome: 'no_control', asked: 'reject' });
    });

    it('sees nothing on a tab that is at another site at every look, and looks again later', async () => {
      const { page, asked } = tab(['a.test', 'b.test', 'c.test', 'c.test']);
      const consent = hand(page);
      expect(await consent.first()).toBe(false);
      expect(asked.onControl).toEqual([]);
      expect(consent.report).toMatchObject({ outcome: 'not_seen', asked: 'reject' });
      expect(await consent.between()).toBe(true);
    });

    it('reads nothing of a document of another host but its host', () => {
      const elsewhere = { document: { documentElement: {} }, location: { hostname: 'a.test' } };
      const value = (expression: string): unknown =>
        JSON.parse(JSON.stringify(runInNewContext(expression, elsewhere)));
      expect(value(consentLookExpression(OPTIONS, HOST))).toEqual({ elsewhere: 'a.test' });
      expect(value(consentLookExpression(null, HOST))).toEqual({ elsewhere: 'a.test' });
      expect(value(consentLookExpression(null, 'a.test'))).toEqual(NOTHING);
      // The hand presses nothing there: what was asked was another site's.
      const control = { host: null, selectors: ['#a'] };
      expect(value(consentAtExpression(control, { x: 1, y: 1 }, HOST))).toBe(false);
      expect(value(consentBoxExpression(control, HOST))).toBeNull();
      expect(value(consentShownExpression(control, HOST))).toBe(false);
      expect(value(consentChoicesOffExpression(control, HOST))).toBe(false);
    });

    /**
     * A tab whose page sends it on to another site while the hand is on its
     * way to the dialog's control, as it waits for its page before the press,
     * or once the first press opened the settings.
     */
    const sentOn = (
      to: string,
      shown: ConsentLook = ONETRUST,
      after: 'hover' | 'wait' | 'press' = 'hover',
    ) => {
      const { page, asked } = fakePage([]);
      let at = HOST;
      page.look = (ask, host) =>
        Promise.resolve(at === host ? (ask === null ? NOTHING : shown) : { elsewhere: at });
      page.onControl = (find, host) => {
        asked.onControl.push(find);
        return Promise.resolve(at === host);
      };
      page.shows = () => Promise.resolve(false);
      const { hand: parts, done } = fakeHand();
      const hover = parts.hover.bind(parts);
      const press = parts.pressButton.bind(parts);
      parts.hover = (selector) => {
        at = after === 'hover' ? to : at;
        return hover(selector);
      };
      parts.pressButton = async (still) => {
        // A message lies over the page as the button is to go down.
        at = after === 'wait' ? to : at;
        if (after === 'wait' && (await still?.()) !== true) {
          return false;
        }
        at = after === 'press' ? to : at;
        return press();
      };
      const consent = new ConsentHand(options, page, parts, stream(), silentLog, fakeClock());
      return { consent, done };
    };
    const ACCEPT = { host: null, selectors: ['#onetrust-accept-btn-handler'] };

    it('presses nothing for a site the tab left on the way, and answers the one it came to', async () => {
      const { consent, done } = sentOn('example.net');
      expect(await consent.first()).toBe(true);
      expect(done.filter((step) => step === 'press')).toHaveLength(1);
      expect(done.at(-2)).toBe(`hover ${consentSelector(ACCEPT, 'example.net')}`);
      expect(consent.report).toMatchObject({ outcome: 'answered', asked: 'accept', layer: 1 });
    });

    it('looks again before the press where the hand had to wait for its page', async () => {
      const left = sentOn('quiet.example.net', ONETRUST, 'wait');
      expect(await left.consent.first()).toBe(true);
      expect(left.done).not.toContain('press');
      expect(left.consent.report).toBeNull();
      const on = sentOn('example.net', ONETRUST, 'wait');
      expect(await on.consent.first()).toBe(true);
      expect(on.done.filter((step) => step === 'press')).toHaveLength(1);
      expect(on.done.at(-2)).toBe(`hover ${consentSelector(ACCEPT, 'example.net')}`);
      expect(on.consent.report).toMatchObject({ outcome: 'answered', asked: 'accept' });
    });

    it('answers the site the tab came to from an open settings layer', async () => {
      const { consent, done } = sentOn('example.net', { ...ONETRUST, reject: false }, 'press');
      expect(await consent.first()).toBe(true);
      expect(done.at(-2)).toBe(`hover ${consentSelector(ACCEPT, 'example.net')}`);
      expect(consent.report).toMatchObject({ outcome: 'answered', asked: 'accept', layer: 1 });
    });

    it('leaves the dialog of the site the tab came to where that says so', async () => {
      const { consent, done } = sentOn('quiet.example.net');
      expect(await consent.first()).toBe(true);
      expect(done).not.toContain('press');
      expect(consent.report).toBeNull();
    });

    it('has one time for the dialogs of every site the tab goes through', async () => {
      const { page } = fakePage([]);
      let at = 0;
      const host = () => `s${String(at)}.test`;
      page.look = (_ask, asked) =>
        Promise.resolve(asked === host() ? ONETRUST : { elsewhere: host() });
      page.onControl = () => Promise.resolve(false);
      const { hand: parts, done } = fakeHand({ thinking: 5000 });
      const hover = parts.hover.bind(parts);
      parts.hover = (selector) => {
        at += 1;
        return hover(selector);
      };
      const clock = fakeClock();
      const consent = new ConsentHand(options, page, parts, stream(), silentLog, clock);
      await consent.first();
      expect(done).not.toContain('press');
      expect(clock.now()).toBeLessThanOrEqual(CONSENT_ANSWER_ALLOWANCE_MS);
      expect(consent.report).toMatchObject({ outcome: 'no_control', answered: null });
    });
  });

  it('leaves a page with no dialog as it was: one look, no wait, no input', async () => {
    const { page, asked } = fakePage([NOTHING]);
    const { hand, done } = fakeHand();
    const clock = fakeClock();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(false);
    expect(asked.looks).toBe(2);
    expect(done).toEqual([]);
    expect(clock.slept).toEqual([]);
    expect(consent.report?.outcome).toBe('not_seen');
  });

  it('waits a drawn while for a dialog whose platform is on the page, and no longer', async () => {
    const marked = { ...NOTHING, marker: true };
    // The dialog comes at the fourth look.
    const late = fakePage([marked, marked, marked, ONETRUST]);
    const clock = fakeClock();
    const consent = new ConsentHand(
      OPTIONS,
      late.page,
      fakeHand().hand,
      stream(),
      silentLog,
      clock,
    );
    expect(await consent.first()).toBe(true);
    expect(consent.report?.outcome).toBe('answered');
    expect(clock.slept.slice(0, 3)).toEqual([200, 200, 200]);
    // A platform that never shows one (a returning visitor): the persona
    // looks for between half of look_ms and all of it, then reads on.
    for (const seed of ['a', 'b', 'c']) {
      const never = fakePage([marked]);
      const waited = fakeClock();
      const quiet = new ConsentHand(
        OPTIONS,
        never.page,
        fakeHand().hand,
        new SeededRandom('c'.repeat(64), `consent:${seed}`),
        silentLog,
        waited,
      );
      expect(await quiet.first()).toBe(false);
      expect(waited.now()).toBeGreaterThanOrEqual(1500);
      expect(waited.now()).toBeLessThanOrEqual(3000);
      expect(quiet.report?.outcome).toBe('not_seen');
      // It goes on looking between turns of the wheel.
      expect(await quiet.between()).toBe(false);
    }
    // With look_ms 0 nothing is waited for.
    const none = fakeClock();
    await new ConsentHand(
      { ...OPTIONS, look_ms: 0 },
      fakePage([marked]).page,
      fakeHand().hand,
      stream(),
      silentLog,
      none,
    ).first();
    expect(none.now()).toBe(0);
  });

  it('answers a dialog that shows only after the scrolling began', async () => {
    const { page } = fakePage([NOTHING, ONETRUST]);
    const { hand, done } = fakeHand();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, fakeClock());
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(true);
    expect(done.at(-1)).toBe('press');
    expect(consent.report?.outcome).toBe('answered');
  });

  it('leaves a dialog with no control for the answer asked, and clicks nothing else', async () => {
    // No refusal and no settings to open on the first layer.
    const { page } = fakePage([{ ...ONETRUST, reject: false, settings: false }]);
    const { hand, done } = fakeHand();
    const log = recording();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), log, fakeClock());
    expect(await consent.first()).toBe(false);
    expect(done).toEqual([]);
    expect(consent.report).toEqual({
      outcome: 'no_control',
      platform: 'onetrust',
      asked: 'reject',
      answered: null,
      layer: 1,
    });
    // It looks again as it reads on, and says so once.
    expect(await consent.between()).toBe(false);
    expect(log.lines).toEqual([
      'info a consent dialog showed with no control in reach for the answer asked: it is left',
    ]);
  });

  it('answers a dialog whose control comes only as the page is read', async () => {
    const bare = { ...ONETRUST, reject: false, settings: false };
    const { page } = fakePage([bare, bare, ONETRUST]);
    const { hand, done } = fakeHand();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, fakeClock());
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(false);
    expect(consent.report).toMatchObject({ outcome: 'no_control', layer: 1 });
    expect(await consent.between()).toBe(true);
    expect(done.at(-1)).toBe('press');
    expect(consent.report).toMatchObject({ outcome: 'answered', layer: 1 });
  });

  it('is done within the time both bounds of a navigation count for it', async () => {
    // The slowest hand there is, every read of two seconds, and a dialog that stays.
    const clock = fakeClock();
    const slow = fakePage([ONETRUST], { on: [false, true], shows: [true] });
    const { page } = slow;
    const slowly =
      <A extends unknown[], T>(read: (...of: A) => Promise<T>) =>
      async (...of: A) => {
        await clock.sleep(2000);
        return read(...of);
      };
    page.shows = slowly(page.shows.bind(page));
    page.onControl = slowly(page.onControl.bind(page));
    const { hand } = fakeHand({ thinking: 5000 });
    const hover = hand.hover.bind(hand);
    hand.hover = async (selector) => {
      await clock.sleep(4000);
      await hover(selector);
    };
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
    await consent.first();
    expect(consent.report?.outcome).toBe('still_shown');
    expect(slow.asked.shows.length).toBeGreaterThan(1);
    expect(clock.now()).toBeLessThanOrEqual(CONSENT_ANSWER_ALLOWANCE_MS + 2500);
  });

  it('does not click where something lies over the control, or the control cannot be reached', async () => {
    const covered = fakePage([ONETRUST], { on: [false, false] });
    const first = fakeHand();
    const consent = new ConsentHand(
      OPTIONS,
      covered.page,
      first.hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    expect(await consent.first()).toBe(true);
    // The hand went twice, as for a link, and never pressed.
    expect(first.done.filter((step) => step === 'press')).toEqual([]);
    expect(first.done).toHaveLength(2);
    expect(consent.report).toMatchObject({ outcome: 'not_on_control', answered: null });
    // A second try that lands is pressed.
    const second = fakePage([ONETRUST], { on: [false, true] });
    const hand = fakeHand();
    const again = new ConsentHand(
      OPTIONS,
      second.page,
      hand.hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await again.first();
    expect(hand.done.at(-1)).toBe('press');
    expect(again.report?.outcome).toBe('answered');
    // A control that cannot be brought into view.
    const away = fakeHand({ hover: new BehaviorError('element_not_reachable', 'away') });
    const log = recording();
    const unreachable = new ConsentHand(
      OPTIONS,
      fakePage([ONETRUST]).page,
      away.hand,
      stream(),
      log,
      fakeClock(),
    );
    await unreachable.first();
    expect(unreachable.report?.outcome).toBe('not_on_control');
    expect(log.lines).toHaveLength(1);
    // Anything else the hand throws is no business of the answer's.
    const broken = fakeHand({ hover: new Error('the display went away') });
    await expect(
      new ConsentHand(
        OPTIONS,
        fakePage([ONETRUST]).page,
        broken.hand,
        stream(),
        silentLog,
        fakeClock(),
      ).first(),
    ).rejects.toThrow('the display went away');
  });

  it('goes to the control again, and looks again, where something came in front at the press', async () => {
    const once = fakePage([ONETRUST]);
    const { hand, done } = fakeHand({ covered: 1 });
    const consent = new ConsentHand(OPTIONS, once.page, hand, stream(), silentLog, fakeClock());
    await consent.first();
    expect(done.map((step) => step.split(' ')[0])).toEqual(['hover', 'covered', 'hover', 'press']);
    expect(once.asked.onControl).toHaveLength(2);
    expect(consent.report?.outcome).toBe('answered');
    // One that comes each time ends the answer with its time, and nothing is pressed.
    const always = fakeHand({ covered: Infinity });
    const log = recording();
    const given = new ConsentHand(
      OPTIONS,
      fakePage([ONETRUST]).page,
      always.hand,
      stream(),
      log,
      fakeClock(),
    );
    await given.first();
    expect(always.done).not.toContain('press');
    expect(given.report?.answered).toBeNull();
    expect(log.lines).toHaveLength(1);
    // One that stays: the hand says so, and nothing is pressed.
    const stays = fakeHand({ hover: new BehaviorError('window_stays', 'still open') });
    const left = new ConsentHand(
      OPTIONS,
      fakePage([ONETRUST]).page,
      stays.hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await left.first();
    expect(stays.done).toHaveLength(1);
    expect(left.report).toMatchObject({ outcome: 'not_on_control', answered: null });
  });

  it('says so when the dialog still shows after the click', async () => {
    const { page, asked } = fakePage([ONETRUST], { shows: [true] });
    const consent = new ConsentHand(
      OPTIONS,
      page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    expect(await consent.first()).toBe(true);
    expect(asked.shows.length).toBeGreaterThan(5);
    expect(consent.report).toEqual({
      outcome: 'still_shown',
      platform: 'onetrust',
      asked: 'reject',
      answered: 'reject',
      layer: 1,
    });
  });

  it('takes a page it cannot read after the click for neither gone nor shown', async () => {
    const unread = fakePage([ONETRUST], { showing: () => null });
    const log = recording();
    const consent = new ConsentHand(
      OPTIONS,
      unread.page,
      fakeHand().hand,
      stream(),
      log,
      fakeClock(),
    );
    await consent.first();
    expect(consent.report).toMatchObject({ outcome: 'answered', layer: 1 });
    expect(log.lines).toContain(
      'warn the persona answered a consent dialog, and the page could not be read after',
    );
    // Read shown once, then never again: still shown, as far as it saw.
    let reads = 0;
    const once = fakePage([ONETRUST], { showing: () => (reads++ === 0 ? true : null) });
    const still = new ConsentHand(
      OPTIONS,
      once.page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await still.first();
    expect(still.report).toMatchObject({ outcome: 'still_shown', layer: 1 });
  });

  it('stops looking at a page it cannot read', async () => {
    const { page, asked } = fakePage([null]);
    const consent = new ConsentHand(
      OPTIONS,
      page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(false);
    expect(asked.looks).toBe(1);
    expect(consent.report?.outcome).toBe('not_seen');
  });

  describe('a first layer with no refusal: the settings layer (owner, 2026-12-21)', () => {
    const FIRST = { ...ONETRUST, reject: false };
    const SETTINGS = { host: null, selectors: ['#onetrust-pc-btn-handler'] };
    const PANEL = { host: null, selectors: ['#onetrust-pc-sdk'], area: true };
    const REJECT = { host: null, selectors: ['.ot-pc-refuse-all-handler'] };
    const SAVE = { host: null, selectors: ['.save-preference-btn-handler'] };
    const CHOICES = {
      host: null,
      selectors: ['#onetrust-pc-sdk input.category-switch-handler'],
      panel: ['#onetrust-pc-sdk'],
    };
    const BANNER = { host: null, selectors: ['#onetrust-banner-sdk'], area: true };
    const hovered = (find: ConsentFind) => `hover ${consentSelector(find, HOST)}`;
    /**
     * What shows, by what the hand did: the banner until its settings are
     * opened, then the settings layer with the controls given, and nothing
     * once the second press answered.
     */
    const showing =
      (done: string[], layer: { open: boolean; reject: boolean; save: boolean }) =>
      (find: ConsentFind) => {
        const presses = done.filter((entry) => entry === 'press').length;
        const key = JSON.stringify(find);
        if (key === JSON.stringify(BANNER)) {
          return presses === 0;
        }
        if (presses !== 1 || !layer.open) {
          return false;
        }
        return (
          key === JSON.stringify(PANEL) ||
          (key === JSON.stringify(REJECT) && layer.reject) ||
          (key === JSON.stringify(SAVE) && layer.save)
        );
      };
    const settingsVisit = (
      layer: { open: boolean; reject: boolean; save: boolean },
      off: boolean[] = [true],
      thinking = 700,
    ) => {
      const { hand, done } = fakeHand({ thinking });
      const { page, asked } = fakePage([FIRST], { showing: showing(done, layer), off });
      const clock = fakeClock();
      const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
      return { consent, done, asked, clock };
    };

    it('opens the settings by hand and clicks their plain refusal', async () => {
      const { consent, done, asked, clock } = settingsVisit({
        open: true,
        reject: true,
        save: true,
      });
      expect(await consent.first()).toBe(true);
      expect(done).toEqual([hovered(SETTINGS), 'press', hovered(REJECT), 'press']);
      expect(asked.onControl).toEqual([SETTINGS, REJECT]);
      expect(asked.shows).toEqual([PANEL, REJECT, BANNER, PANEL]);
      // It read each layer before its hand went there; it never read a choice.
      expect(clock.slept.filter((ms) => ms === 700)).toHaveLength(2);
      expect(asked.off).toEqual([]);
      expect(consent.report).toEqual({
        outcome: 'answered',
        platform: 'onetrust',
        asked: 'reject',
        answered: 'reject',
        layer: 2,
      });
    });

    it('saves where the layer has no refusal and every choice reads off, read again before the press', async () => {
      const { consent, done, asked } = settingsVisit({ open: true, reject: false, save: true });
      await consent.first();
      expect(done).toEqual([hovered(SETTINGS), 'press', hovered(SAVE), 'press']);
      expect(asked.off).toEqual([CHOICES, CHOICES]);
      // Where the pointer rests is the last thing read before the press.
      expect(asked.onControl).toEqual([SETTINGS, SAVE, SAVE]);
      expect(consent.report).toMatchObject({ outcome: 'answered', answered: 'reject', layer: 2 });
    });

    it('never saves a choice that reads on, and never turns one: it leaves the dialog', async () => {
      const { consent, done, asked } = settingsVisit({ open: true, reject: false, save: true }, [
        false,
      ]);
      expect(await consent.first()).toBe(true);
      // One click, to open the settings; none on the layer.
      expect(done).toEqual([hovered(SETTINGS), 'press']);
      // It looked a while for a way it could take, and found none.
      expect(asked.off.length).toBe(10);
      expect(consent.report).toEqual({
        outcome: 'no_control',
        platform: 'onetrust',
        asked: 'reject',
        answered: null,
        layer: 2,
      });
    });

    it('does not press a save whose choice turned on while the pointer went there', async () => {
      const { consent, done } = settingsVisit({ open: true, reject: false, save: true }, [
        true,
        false,
      ]);
      await consent.first();
      expect(done).toEqual([hovered(SETTINGS), 'press', hovered(SAVE)]);
      expect(consent.report).toMatchObject({ outcome: 'no_control', layer: 2 });
    });

    it('leaves a dialog whose settings never open, after a short look', async () => {
      const { consent, done, clock } = settingsVisit({ open: false, reject: false, save: false });
      await consent.first();
      expect(done).toEqual([hovered(SETTINGS), 'press']);
      expect(clock.slept.filter((ms) => ms === 200)).toHaveLength(10);
      expect(consent.report).toMatchObject({ outcome: 'no_control', answered: null, layer: 2 });
    });

    it('opens no settings to accept, and none a platform does not name', async () => {
      const accepting = fakePage([{ ...ONETRUST, accept: false }]);
      const accept = fakeHand();
      const consent = new ConsentHand(
        { ...OPTIONS, answer: 'accept' },
        accepting.page,
        accept.hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await consent.first();
      expect(accept.done).toEqual([]);
      expect(consent.report).toMatchObject({ outcome: 'no_control', layer: 1 });
      const bare = {
        ...OPTIONS,
        platforms: OPTIONS.platforms.map((platform) => ({ ...platform, settings: [] })),
      };
      expect(settingsOf(bare, FIRST)).toBeNull();
      // A save with no choices to read is no save the persona clicks.
      const blind = {
        ...OPTIONS,
        platforms: OPTIONS.platforms.map((platform) => ({
          ...platform,
          panel_reject: [],
          choices: [],
        })),
      };
      expect(panelOf(blind, FIRST)).toBeNull();
      // Nor is one of a layer that is not named: its other choices could not be read.
      const loose = {
        ...OPTIONS,
        platforms: OPTIONS.platforms.map((platform) => ({ ...platform, panel: [] })),
      };
      expect(panelOf(loose, FIRST)).toEqual({
        reject: REJECT,
        save: null,
        choices: null,
        shown: { host: null, selectors: [...REJECT.selectors, ...SAVE.selectors] },
      });
      expect(panelOf(OPTIONS, FIRST)).toEqual({
        reject: REJECT,
        save: SAVE,
        choices: CHOICES,
        shown: PANEL,
      });
    });

    it('stops starting steps once its time is used up, and says where it stopped', async () => {
      // A thought of 25 s: the settings open, and nothing after is started.
      const { consent, done, asked } = settingsVisit(
        { open: true, reject: true, save: true },
        [true],
        25_000,
      );
      expect(await consent.first()).toBe(true);
      expect(done).toEqual([hovered(SETTINGS), 'press']);
      expect(asked.shows).toEqual([]);
      expect(consent.report).toMatchObject({ outcome: 'no_control', answered: null, layer: 2 });
    });

    it('says what it had done when the page goes on to another document mid-answer', async () => {
      const moved = new Error('the page went on to another document');
      // Before any press: seen, nothing pressed.
      const before = fakePage([FIRST]);
      before.page.onControl = () => Promise.reject(moved);
      const early = new ConsentHand(
        OPTIONS,
        before.page,
        fakeHand().hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await expect(early.first()).rejects.toBe(moved);
      expect(early.report).toEqual({
        outcome: 'not_on_control',
        platform: 'onetrust',
        asked: 'reject',
        answered: null,
        layer: 1,
      });
      // After the refusal's press, at the first look whether it went away:
      // answered, as it was.
      const pressed = fakePage([ONETRUST]);
      pressed.page.shows = () => Promise.reject(moved);
      const going = new ConsentHand(
        OPTIONS,
        pressed.page,
        fakeHand().hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await expect(going.first()).rejects.toBe(moved);
      expect(going.report).toEqual({
        outcome: 'answered',
        platform: 'onetrust',
        asked: 'reject',
        answered: 'reject',
        layer: 1,
      });
      // After the settings were opened: left there.
      const after = fakePage([FIRST]);
      after.page.shows = () => Promise.reject(moved);
      const late = new ConsentHand(
        OPTIONS,
        after.page,
        fakeHand().hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await expect(late.first()).rejects.toBe(moved);
      expect(late.report).toMatchObject({ outcome: 'no_control', answered: null, layer: 2 });
    });

    it("opens the fallback's settings by their words, and saves only by the choices of its own dialog", () => {
      const options: Asking = {
        ...OPTIONS,
        text: {
          container: ['cookie'],
          reject: ['reject all', 'reject'],
          accept: ['accept all'],
          settings: ['settings'],
          panel_reject: ['reject all'],
          save: ['save'],
        },
      };
      const text: ConsentLook = { ...NOTHING, platform: 'text', accept: true, settings: true };
      expect(settingsOf(options, text)).toEqual({
        container: ['cookie'],
        phrases: ['settings'],
        beside: ['accept all'],
      });
      const save = { container: ['cookie'], phrases: ['save'] };
      expect(panelOf(options, text)).toEqual({
        reject: { container: ['cookie'], phrases: ['reject all'] },
        save,
        choices: save,
        shown: { container: ['cookie'], phrases: ['reject all', 'save'] },
      });
      expect(settingsOf(OPTIONS, text)).toBeNull();
    });
  });

  it('answers the fallback by visible text with its own phrases', async () => {
    const text: ConsentLook = {
      platform: 'text',
      index: -1,
      marker: false,
      reject: true,
      accept: true,
      settings: false,
    };
    const { page, asked } = fakePage([text]);
    const consent = new ConsentHand(
      OPTIONS,
      page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await consent.first();
    expect(asked.onControl).toEqual([{ container: ['cookie'], phrases: ['reject all'] }]);
    expect(asked.shows).toEqual([{ container: ['cookie'], phrases: ['reject all', 'accept all'] }]);
    expect(consent.report).toMatchObject({ platform: 'text', outcome: 'answered' });
    // Without a fallback there is nothing to find.
    expect(controlOf({ ...OPTIONS, text: null }, text, 'reject')).toBeNull();
    expect(dialogOf({ ...OPTIONS, text: null }, text)).toBeNull();
    expect(controlOf(OPTIONS, { ...ONETRUST, index: 9 }, 'reject')).toBeNull();
    expect(dialogOf(OPTIONS, { ...ONETRUST, index: 9 })).toBeNull();
  });

  describe("the fallback's refusal, in a document (F332)", () => {
    /** The words Kage sends from the shipped file. */
    const shipped = JSON.parse(
      readFileSync(
        fileURLToPath(new URL('../../../../tests/fixtures/consent/shipped.json', import.meta.url)),
        'utf8',
      ),
    ) as Omit<ConsentOptions, 'answer'>;
    const options: Asking = { ...shipped, answer: 'reject', platforms: [] };
    const COOKIES = 'This site uses cookies.';

    /** A box of the page: its attributes, what it says, and its buttons. */
    interface Box {
      readonly attributes: Record<string, string>;
      readonly says: string;
      readonly buttons: readonly string[];
      /** Those of `buttons` that are something else: a link to another page, or what submits a form. */
      readonly others?: Record<string, 'a' | 'input' | 'submit'>;
      /** Those of `buttons` that lie below the window. */
      readonly away?: readonly string[];
      /** What an element of the box holds that nobody reads. */
      readonly unread?: { readonly in: 'script' | 'style' | 'noscript'; readonly text: string };
      /** Those of `buttons` that do not show. */
      readonly hidden?: readonly string[];
    }
    const named = (name: string, says: string, ...buttons: string[]): Box => ({
      attributes: { class: name },
      says,
      buttons,
    });

    /** Whether the page has no doctype: the window then scrolls its body. */
    let quirks = false;
    /** Evaluates a read as a browser does, in a document that holds these boxes and nothing else. */
    const read = (expression: string, boxes: readonly Box[], links = 0): unknown => {
      let laid = 0;
      interface Node {
        readonly nodeType: number;
        readonly localName: string;
        readonly data: string;
        readonly children: Node[];
        parentElement: Node | null;
      }
      const text = (data: string): Node => ({
        nodeType: 3,
        localName: '',
        data,
        children: [],
        parentElement: null,
      });
      const element = (localName: string, attributes: Record<string, string>, children: Node[]) => {
        // The buttons lie side by side, the first at 0, in the order of the page.
        const left = 'value' in attributes ? 10 * laid++ : 0;
        const top = 'away' in attributes ? 2000 : 300;
        const node = {
          nodeType: 1,
          data: '',
          localName,
          children,
          parentElement: null as Node | null,
          id: attributes['id'] ?? '',
          className: attributes['class'] ?? '',
          type: localName === 'input' || 'form' in attributes ? 'submit' : 'button',
          value: attributes['value'],
          form: 'form' in attributes ? {} : null,
          getAttribute: (name: string) => attributes[name] ?? null,
          contains: (other: Node) => {
            let within: Node | null = other;
            while (within !== null && within !== node) {
              within = within.parentElement;
            }
            return within !== null;
          },
          checkVisibility: () => !('hidden' in attributes),
          getClientRects: () =>
            'hidden' in attributes
              ? []
              : [
                  {
                    x: left,
                    y: top,
                    left,
                    right: left + 9,
                    top,
                    bottom: top + 30,
                    width: 9,
                    height: 30,
                  },
                ],
        };
        for (const child of children) {
          child.parentElement = node;
        }
        return node;
      };
      const buttons: Node[] = [];
      const more = Array.from({ length: links }, () =>
        element('a', { href: '/more' }, [element('span', {}, [text('More')])]),
      );
      const body = element(
        'body',
        {},
        boxes.map((box) => {
          const own = box.buttons.map((says) => {
            const kind = box.others?.[says];
            return element(
              kind === undefined || kind === 'submit' ? 'button' : kind,
              {
                href: '/elsewhere',
                value: says,
                ...(kind === 'submit' ? { form: '' } : {}),
                ...(box.hidden?.includes(says) === true ? { hidden: '' } : {}),
                ...(box.away?.includes(says) === true ? { away: '' } : {}),
              },
              kind === 'input' ? [] : [text(says)],
            );
          });
          buttons.push(...own);
          const unread = box.unread ? [element(box.unread.in, {}, [text(box.unread.text)])] : [];
          return element('div', box.attributes, [
            ...unread,
            element('p', {}, [text(box.says)]),
            ...own,
          ]);
        }),
      );
      const all = (node: Node): Node[] => node.children.flatMap((child) => [child, ...all(child)]);
      const page = { clientWidth: 1200, clientHeight: 800, scrollWidth: 1200, scrollHeight: 4000 };
      const root = quirks ? { ...page, clientHeight: 8, scrollHeight: 8 } : page;
      const value: unknown = runInNewContext(expression, {
        innerWidth: 1200,
        innerHeight: 800,
        scrollX: 0,
        scrollY: 0,
        location: { hostname: HOST },
        getComputedStyle: () => ({ direction: 'ltr', visibility: 'visible', opacity: '1' }),
        document: {
          documentElement: root,
          scrollingElement: page,
          body,
          querySelectorAll: (selector: string) =>
            [...more, ...buttons].filter((node) =>
              selector
                .split(', ')
                .includes(node.localName === 'input' ? 'input[type="submit" i]' : node.localName),
            ),
          createTreeWalker: (from: Node) => {
            const nodes = all(from);
            const walker = {
              currentNode: from,
              nextNode: () => {
                const next = nodes.shift();
                walker.currentNode = next ?? walker.currentNode;
                return next ?? null;
              },
            };
            return walker;
          },
        },
      });
      return JSON.parse(JSON.stringify(value));
    };
    const look = (...boxes: Box[]) =>
      read(consentLookExpression(options, HOST), boxes) as ConsentLook;
    const shows = (find: ConsentFind | null, ...boxes: Box[]) =>
      find !== null && read(consentShownExpression(find, HOST), boxes);
    /** What the persona presses on a page that shows these boxes, by what the button says, and its report. */
    const visit = async (...boxes: Box[]) => {
      const { page } = fakePage([look(...boxes)]);
      const { hand, done } = fakeHand();
      const consent = new ConsentHand(options, page, hand, stream(), silentLog, fakeClock());
      await consent.first();
      const labels = boxes.flatMap((box) => box.buttons);
      const pressed = done.flatMap((step, index) => {
        const aim = done[index + 1] === 'press' ? consentFindOf(step.slice('hover '.length)) : null;
        const at =
          aim && (read(consentBoxExpression(aim.find, aim.host), boxes) as { x: number } | null);
        return at ? [labels[at.x / 10]] : [];
      });
      return { outcome: consent.report?.outcome, pressed };
    };
    const answered = (says: string) => ({ outcome: 'answered', pressed: [says] });
    const LEFT = { outcome: 'no_control', pressed: [] };

    it('is pressed where its words say what they refuse, in a box known by its name alone', async () => {
      for (const says of [COOKIES, 'We value your privacy.', '']) {
        for (const refusal of ['Reject all', 'Alle ablehnen', 'Necessary cookies only']) {
          expect(await visit(named('cookie-bar', says, refusal))).toEqual(answered(refusal));
        }
      }
    });

    it('is found on a page without a doctype, whose document is lower than its window (F684)', async () => {
      quirks = true;
      try {
        expect(await visit(named('cookie-bar', COOKIES, 'Reject all'))).toEqual(
          answered('Reject all'),
        );
      } finally {
        quirks = false;
      }
    });

    it('is pressed where it is one word, in a dialog that says "cookie" and can be accepted', async () => {
      for (const [refusal, acceptance] of [
        ['Decline', 'Accept'],
        ['Reject', 'Accept all'],
        ['Ablehnen', 'Alle akzeptieren'],
        ['Refuser', 'Tout accepter'],
        ['Rifiuta', 'Accetta'],
        ['Rechazar', 'Aceptar'],
        ['Weigeren', 'Accepteren'],
      ] as const) {
        const box = named('consent-bar', COOKIES, acceptance, refusal);
        expect(await visit(box)).toEqual(answered(refusal));
        const dialog: Box = { ...box, attributes: { role: 'dialog' } };
        expect(await visit(dialog)).toEqual(answered(refusal));
      }
    });

    it('takes a link or a submit that accepts for what the dialog says, and never presses it', async () => {
      for (const other of ['a', 'input', 'submit'] as const) {
        const box = {
          ...named('cookie-bar', COOKIES, 'Decline', 'Accept'),
          others: { Accept: other },
        };
        expect(await visit(box)).toEqual(answered('Decline'));
        expect(look(box)).toMatchObject({ reject: true, accept: false });
      }
      // Nor does it have to be in reach.
      const below = { ...named('cookie-bar', COOKIES, 'Decline', 'Accept'), away: ['Accept'] };
      expect(await visit(below)).toEqual(answered('Decline'));
      expect(look(below)).toMatchObject({ reject: true, accept: false });
    });

    it('is left where it is one word and nothing says what it refuses, and the report says so', async () => {
      // Nothing there accepts with a word Kage knows.
      expect(await visit(named('cookie-club', 'The Cookie Club', 'Decline', 'Join'))).toEqual(LEFT);
      expect(await visit(named('cookie-bar', COOKIES, 'Decline'))).toEqual(LEFT);
      // Its text does not say "cookie".
      expect(await visit(named('privacy-box', 'Our terms changed.', 'Decline', 'Accept'))).toEqual(
        LEFT,
      );
      // The name of the box says it, and its text does not.
      expect(await visit(named('cookie-bar', 'Our terms changed.', 'Decline', 'Accept'))).toEqual(
        LEFT,
      );
      // Only a part of it says so that nobody reads.
      for (const unread of ['script', 'style', 'noscript'] as const) {
        const terms = named('privacy-box', 'Our terms changed.', 'Decline', 'Accept');
        const box: Box = { ...terms, unread: { in: unread, text: 'document.cookie = "a=1"' } };
        expect(await visit(box), unread).toEqual(LEFT);
      }
      // What accepts does not show.
      expect(
        await visit({ ...named('cookie-bar', COOKIES, 'Decline', 'Accept'), hidden: ['Accept'] }),
      ).toEqual(LEFT);
      // Two buttons of the box say it.
      expect(look(named('cookie-bar', COOKIES, 'Decline', 'Decline', 'Accept'))).toMatchObject({
        reject: false,
        accept: true,
      });
      // What accepts in another box is not beside it.
      expect(
        await visit(
          named('cookie-club', 'The Cookie Club', 'Decline', 'Join'),
          named('cookie-bar', COOKIES, 'Accept all'),
        ),
      ).toEqual(LEFT);
    });

    it('is left whichever word it is, however the file writes it', async () => {
      const words = shipped.text?.reject.filter((phrase) => !/\s/.test(phrase)) ?? [];
      expect(words.length).toBeGreaterThan(5);
      for (const word of words) {
        const terms = named('privacy-box', 'Our terms changed.', word, 'Accept');
        expect(await visit(terms), word).toEqual(LEFT);
        for (const written of [word.toUpperCase(), ` ${word} `]) {
          const text = { ...(options.text as ConsentText), reject: [written] };
          const seen = read(consentLookExpression({ ...options, text }, HOST), [terms]);
          expect(seen, written).toMatchObject({ reject: false, accept: true });
        }
      }
    });

    it('is left beside a refusal that says what it refuses, which is pressed', async () => {
      const clear = 'Continue without accepting';
      expect(await visit(named('privacy-box', 'Your data.', 'Decline', clear))).toEqual(
        answered(clear),
      );
      const box = named('privacy-box', 'Your data.', 'Decline', 'Accept', clear);
      expect(await visit(box)).toEqual(answered(clear));
    });

    it('keeps the settings of its dialog closed where it is left', async () => {
      const terms = named('privacy-box', 'Our terms changed.', 'Decline', 'Accept', 'Settings');
      const bar = named('cookie-bar', COOKIES, 'Accept all');
      const plain = named('privacy-box', 'Our terms changed.', 'Decline', 'Accept');
      const more = named('cookie-bar', COOKIES, 'Accept all', 'Settings');
      for (const boxes of [[terms], [terms, bar], [bar, terms], [plain, more]]) {
        expect(look(...boxes)).toMatchObject({ reject: false, accept: true, settings: false });
        expect(await visit(...boxes)).toEqual(LEFT);
      }
    });

    it('keeps settings closed that it cannot judge, on a page with more than one look reads', () => {
      const terms = named('privacy-box', 'Our terms changed.', 'Decline', 'Accept', 'Settings');
      for (let links = 10_000; links <= 15_000; links += 500) {
        const seen = read(consentLookExpression(options, HOST), [terms], links);
        expect(seen, String(links)).toMatchObject({ reject: false, settings: false });
      }
    });

    it('is found in the dialog that says it, whatever box comes before', async () => {
      const club = named('cookie-club', 'The Cookie Club', 'Decline', 'Join');
      expect(await visit(club, named('cookie-bar', COOKIES, 'Accept all', 'Reject all'))).toEqual(
        answered('Reject all'),
      );
    });

    it('still shows its dialog after an acceptance, whatever is beside it', () => {
      const accepting: Asking = { ...options, answer: 'accept' };
      const find = dialogOf(accepting, look(named('cookie-bar', COOKIES, 'Decline', 'Accept')));
      const after = named('cookie-bar', COOKIES, 'Decline', 'Saving');
      expect(find !== null && read(consentShownExpression(find, HOST), [after])).toBe(true);
    });

    it('is found the same way by the hand and by the look that the dialog went away', () => {
      const seen = look(named('cookie-bar', COOKIES, 'Decline', 'Accept'));
      const finds = [controlOf(options, seen, 'reject'), dialogOf(options, seen)];
      for (const find of finds) {
        expect(find).not.toBeNull();
        expect(shows(find, named('cookie-bar', COOKIES, 'Decline', 'Accept'))).toBe(true);
        expect(shows(find, named('cookie-club', 'The Cookie Club', 'Decline', 'Join'))).toBe(false);
      }
    });

    it('does not take a box that is left, or what accepts there, for the dialog it answered', () => {
      const terms = named('privacy-box', 'Our terms changed.', 'Decline', 'Accept');
      for (const bar of [
        named('cookie-bar', COOKIES, 'Accept all', 'Reject all'),
        named('cookie-bar', COOKIES, 'Accept all', 'Decline'),
        named('cookie-bar', COOKIES, 'Accept all', 'Settings'),
        named('privacy-bar', 'Your data.', 'Accept all', 'Settings'),
      ]) {
        const find = dialogOf(options, look(terms, bar));
        expect(shows(find, terms, bar)).toBe(true);
        expect(shows(find, terms)).toBe(false);
      }
      // What accepts in a dialog of cookies counts, whatever became of its refusal.
      const bar = named('cookie-bar', COOKIES, 'Decline', 'Accept');
      const find = dialogOf(options, look(bar));
      expect(shows(find, { ...bar, away: ['Decline'] })).toBe(true);
    });
  });

  it('writes its looks as reads that name only what the recognisers name', () => {
    const look = consentLookExpression(OPTIONS, HOST);
    expect(look).toContain('#onetrust-banner-sdk');
    expect(look).toContain('"host":"#usercentrics-root"');
    expect(look).toContain('"reject all"');
    // A dialog is one in view, and a text dialog says "cookie".
    expect(look).toContain('inReach');
    expect(look).toContain("includes('cookie')");
    expect(consentFindOf(`${CONSENT_PREFIX}{not json`)).toBeNull();
    // Reads, not writes: no click, no focus, no event and no change of the page.
    for (const expression of [
      look,
      consentBoxExpression({ host: null, selectors: ['#a'] }, HOST),
      consentAtExpression({ container: ['cookie'], phrases: ['ok'] }, { x: 10.4, y: 20.6 }, HOST),
      consentShownExpression({ host: '#h', selectors: ['#b'] }, HOST),
      consentChoicesOffExpression({ host: null, selectors: ['#c input'] }, HOST),
      consentChoicesOffExpression({ container: ['cookie'], phrases: ['save'] }, HOST),
    ]) {
      for (const write of [
        '.click(',
        'dispatchEvent',
        '.focus(',
        'setAttribute',
        'remove(',
        'appendChild',
        'innerHTML =',
        'cookie =',
      ]) {
        expect(expression, write).not.toContain(write);
      }
      // Each is one expression the engine can evaluate.
      expect(() => new Script(`(${expression});`)).not.toThrow();
    }
    expect(
      consentAtExpression({ host: null, selectors: ['#a'] }, { x: 10.4, y: 20.6 }, HOST),
    ).toContain('elementFromPoint(10, 21)');
    const find = { host: null, selectors: ['#a'] };
    expect(consentFindOf(consentSelector(find, HOST))).toEqual({ find, host: HOST });
    expect(consentFindOf('#a')).toBeNull();
    expect(consentFindOf('kage-link:{}')).toBeNull();
  });
});
